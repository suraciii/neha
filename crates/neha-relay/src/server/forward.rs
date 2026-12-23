//! Public tunnel forwarding: Host routing, offline answers, HTTP streaming,
//! WebSocket upgrade piping, and per-address bandwidth accounting.

use std::collections::HashSet;
use std::error::Error as StdError;
use std::future::Future as _;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::http::header::{
    ACCEPT, CACHE_CONTROL, CONNECTION, CONTENT_TYPE, HOST, RETRY_AFTER, UPGRADE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode, Uri, Version};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{OwnedSemaphorePermit, oneshot};
use tokio::time::Instant;

use super::limits::TrafficLimiter;
use super::registry::OpenRequest;
use super::{IDLE_TIMEOUT, OPEN_STREAM_TIMEOUT, SLOW_WRITE_TIMEOUT, ServerState, UPGRADE_TIMEOUT};
use crate::protocol::{canonical_ip, is_loopback};
use crate::tunnel::tunnel_stream;
use crate::tunnel::write_stream_header;

/// The maximum bytes copied in one read from an upgraded connection.
const TUNNEL_BUFFER_BYTES: usize = 16 * 1024;

/// Returns the request's single `Host` header.
///
/// A missing header returns `Ok(None)`; a non-ASCII value or two or more
/// `Host` values return `Err(())`, because HTTP/1.1 allows exactly one valid
/// ASCII Host and an ambiguous Host must never be routed.
pub(super) fn single_host(headers: &HeaderMap) -> Result<Option<&HeaderValue>, ()> {
    let mut values = headers.get_all(HOST).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() || first.to_str().is_err() {
        return Err(());
    }
    Ok(Some(first))
}

/// Routes one public request whose path is not a relay endpoint.
pub(super) async fn proxy_request(
    state: Arc<ServerState>,
    peer: SocketAddr,
    request: Request<Body>,
) -> Response {
    let host = match single_host(request.headers()) {
        Ok(Some(value)) => value.to_str().expect("single_host checks ASCII").to_owned(),
        Ok(None) | Err(()) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let Some(slug) = state.config.domain.slug_from_authority(&host) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if state.is_shutting_down() {
        return shutting_down();
    }
    let (visitor_ip, visitor) = visitor_address(&state, peer, request.headers());
    let Some(session) = state
        .registry
        .lock()
        .expect("the registry lock is not poisoned")
        .get(&slug)
    else {
        return offline_response(&request);
    };
    if !state.limiter.allow(visitor_ip) {
        return too_many_requests();
    }
    let Ok(permit) = session.streams.clone().try_acquire_owned() else {
        return tunnel_busy();
    };
    let Some(yamux_stream) = open_stream(&session, &slug).await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let mut stream = PermittedStream::new(tunnel_stream(yamux_stream), permit);
    if write_stream_header(&mut stream, Some(visitor))
        .await
        .is_err()
    {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let (mut sender, connection) =
        match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await {
            Ok(pair) => pair,
            Err(_) => return StatusCode::BAD_GATEWAY.into_response(),
        };
    let connection_task = tokio::spawn(async move {
        let _ = connection.with_upgrades().await;
    });
    let (parts, body) = request.into_parts();
    let on_upgrade = parts.extensions.get::<OnUpgrade>().cloned();
    let websocket = is_websocket_upgrade(&parts.headers);
    let target = parts
        .uri
        .path_and_query()
        .map_or("/", |value| value.as_str());
    let Ok(uri) = Uri::builder().path_and_query(target).build() else {
        connection_task.abort();
        return StatusCode::BAD_REQUEST.into_response();
    };
    let headers = forwarded_request_headers(&parts.headers, websocket);
    let start = Instant::now();
    let progress = Arc::new(BodyProgress::new(start));
    let counted_request_body = CountedBody::new(body, state.limiter.clone(), visitor_ip, "request");
    let request_body = ProgressBody::new(counted_request_body, Arc::clone(&progress));
    let mut outbound = Request::new(request_body);
    *outbound.method_mut() = parts.method;
    *outbound.uri_mut() = uri;
    *outbound.version_mut() = Version::HTTP_11;
    *outbound.headers_mut() = headers;
    let header_timeout = state.response_header_timeout();
    let max_header_deadline = start + state.max_request_header_wait();
    let mut deadline = (start + header_timeout).min(max_header_deadline);
    let mut response_future = std::pin::pin!(sender.send_request(outbound));
    let response = loop {
        tokio::select! {
            result = &mut response_future => match result {
                Ok(response) => break response,
                Err(error) => {
                    connection_task.abort();
                    tracing::debug!(
                        target: "neha::relay",
                        event = "relay.forward.failed",
                        error = %error,
                        "the tunneled request failed"
                    );
                    if !state.limiter.allow(visitor_ip) {
                        return too_many_requests();
                    }
                    return StatusCode::BAD_GATEWAY.into_response();
                }
            },
            () = tokio::time::sleep_until(deadline) => {
                let latest = progress.deadline(header_timeout).min(max_header_deadline);
                if Instant::now() < latest {
                    deadline = latest;
                    continue;
                }
                connection_task.abort();
                return StatusCode::GATEWAY_TIMEOUT.into_response();
            }
        }
    };
    let mut response = response;
    let status = response.status();
    let backend_upgrade = hyper::upgrade::on(&mut response);
    if status == StatusCode::SWITCHING_PROTOCOLS {
        let (Some(public_upgrade), true) = (on_upgrade, websocket) else {
            connection_task.abort();
            return StatusCode::BAD_GATEWAY.into_response();
        };
        let mut headers = forwarded_response_headers(response.headers());
        headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        let limiter = state.limiter.clone();
        let active = state.track_tunnel();
        tokio::spawn(async move {
            let _active = active;
            let _connection_task = connection_task;
            if let Err(error) =
                tunnel_upgrade(public_upgrade, backend_upgrade, limiter, visitor_ip).await
            {
                tracing::debug!(
                    target: "neha::relay",
                    event = "relay.tunnel.failed",
                    error = %error,
                    "an upgraded tunnel ended with an error"
                );
            }
        });
        let mut answer = Response::new(Body::empty());
        *answer.status_mut() = status;
        *answer.headers_mut() = headers;
        return answer;
    }
    let headers = forwarded_response_headers(response.headers());
    let counted_response_body = CountedBody::new(
        response.into_body(),
        state.limiter.clone(),
        visitor_ip,
        "response",
    );
    let mut answer = Response::new(Body::new(counted_response_body));
    *answer.status_mut() = status;
    *answer.headers_mut() = headers;
    answer
}

async fn open_stream(
    session: &super::registry::SessionHandle,
    slug: &str,
) -> Option<yamux::Stream> {
    let (reply, response) = oneshot::channel();
    if session.open.try_send(OpenRequest { reply }).is_err() {
        return None;
    }
    match tokio::time::timeout(OPEN_STREAM_TIMEOUT, response).await {
        Ok(Ok(Ok(stream))) => Some(stream),
        Ok(Ok(Err(_))) => None,
        Ok(Err(_)) | Err(_) => {
            tracing::debug!(
                target: "neha::relay",
                event = "relay.open_stream.failed",
                slug,
                "the tunnel session did not open a stream"
            );
            None
        }
    }
}

/// Returns the visitor IP to account and the address sent in the stream header.
///
/// A trusted proxy's last `X-Forwarded-For` address wins when it is a usable
/// non-loopback address; otherwise the TCP peer stands in.
pub(super) fn visitor_address(
    state: &ServerState,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> (IpAddr, SocketAddr) {
    let mut ip = canonical_ip(peer.ip());
    if state.config.trust_proxy
        && let Some(forwarded) = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit(',').next())
            .and_then(|value| value.trim().parse::<IpAddr>().ok())
            .map(canonical_ip)
        && !is_loopback(forwarded)
        && !forwarded.is_unspecified()
    {
        ip = forwarded;
    }
    (ip, SocketAddr::new(ip, peer.port()))
}

fn offline_response(request: &Request<Body>) -> Response {
    let path = request.uri().path();
    let accepts_json = request
        .headers()
        .get_all(ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            value.split(',').any(|part| {
                part.trim()
                    .to_ascii_lowercase()
                    .starts_with("application/json")
            })
        });
    let wants_json = path == "/api" || path.starts_with("/api/") || accepts_json;
    let (content_type, body) = if wants_json {
        (
            "application/json; charset=utf-8",
            serde_json::json!({
                "error": "offline",
                "message": "Your computer may be offline or asleep.",
            })
            .to_string(),
        )
    } else {
        ("text/html; charset=utf-8", OFFLINE_PAGE.to_owned())
    };
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(RETRY_AFTER, HeaderValue::from_static("5"));
    response
}

const OFFLINE_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>Your computer is offline</title>\
<style>body{font-family:system-ui,sans-serif;max-width:32rem;margin:12vh auto;padding:0 1.5rem;\
line-height:1.5;color:#1f2328;background:#fff}@media(prefers-color-scheme:dark){body{color:#e6edf3;\
background:#0d1117}}h1{font-size:1.4rem}hr{border:0;border-top:1px solid #d0d7de;margin:2rem 0}\
@media(prefers-color-scheme:dark){hr{border-top-color:#30363d}}p{margin:.5rem 0}</style></head>\
<body><h1>Your computer is offline</h1>\
<p>Your computer may be offline or asleep. Wake it, or keep Neha running, then try again.</p>\
<hr><div lang=\"zh-CN\"><h1>你的电脑当前离线</h1>\
<p>你的电脑可能已离线或休眠。请唤醒电脑，或保持 Neha 运行后再试。</p></div></body></html>";

fn too_many_requests() -> Response {
    let mut response = Response::new(Body::from(
        "the hourly bandwidth limit for this address is reached; try again later",
    ));
    *response.status_mut() = StatusCode::TOO_MANY_REQUESTS;
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("60"));
    response
}

fn shutting_down() -> Response {
    let mut response = Response::new(Body::from("the relay is shutting down"));
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn tunnel_busy() -> Response {
    let mut response = Response::new(Body::from(
        "this tunnel already has its maximum concurrent streams; try again shortly",
    ));
    *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

fn forwarded_request_headers(headers: &HeaderMap, websocket: bool) -> HeaderMap {
    let mut forwarded = end_to_end_headers(headers);
    // `Host` is end-to-end, so a hop-by-hop `Connection: host` token must not
    // strip the authority this request was routed for.
    if let Ok(Some(host)) = single_host(headers) {
        forwarded.insert(HOST, host.clone());
    }
    if websocket {
        forwarded.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
        forwarded.insert(UPGRADE, HeaderValue::from_static("websocket"));
    } else {
        forwarded.insert(CONNECTION, HeaderValue::from_static("close"));
    }
    forwarded
}

fn forwarded_response_headers(headers: &HeaderMap) -> HeaderMap {
    end_to_end_headers(headers)
}

/// Strips hop-by-hop headers, including any the `Connection` header names.
fn end_to_end_headers(headers: &HeaderMap) -> HeaderMap {
    let mut removed: HashSet<HeaderName> = connection_tokens(headers)
        .into_iter()
        .filter_map(|token| HeaderName::from_bytes(token.as_bytes()).ok())
        .collect();
    for name in [
        CONNECTION,
        HeaderName::from_static("proxy-connection"),
        HeaderName::from_static("keep-alive"),
        HeaderName::from_static("proxy-authenticate"),
        HeaderName::from_static("proxy-authorization"),
        HeaderName::from_static("te"),
        HeaderName::from_static("trailer"),
        HeaderName::from_static("transfer-encoding"),
        UPGRADE,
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

fn is_websocket_upgrade(headers: &HeaderMap) -> bool {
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

type BoxError = Box<dyn StdError + Send + Sync>;

struct LimitExceeded {
    direction: &'static str,
}

impl std::fmt::Display for LimitExceeded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the hourly bandwidth limit was reached while streaming the {}",
            self.direction
        )
    }
}

impl std::fmt::Debug for LimitExceeded {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LimitExceeded")
            .field("direction", &self.direction)
            .finish()
    }
}

impl StdError for LimitExceeded {}

struct BodyIdle {
    direction: &'static str,
}

impl std::fmt::Display for BodyIdle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the {} streamed no data for {} seconds",
            self.direction,
            IDLE_TIMEOUT.as_secs()
        )
    }
}

impl std::fmt::Debug for BodyIdle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BodyIdle")
            .field("direction", &self.direction)
            .finish()
    }
}

impl StdError for BodyIdle {}

/// Charges each streamed data frame to the visitor and bounds body idle time.
struct CountedBody<B> {
    inner: B,
    limiter: TrafficLimiter,
    ip: IpAddr,
    direction: &'static str,
    idle: Pin<Box<tokio::time::Sleep>>,
}

impl<B> CountedBody<B> {
    fn new(inner: B, limiter: TrafficLimiter, ip: IpAddr, direction: &'static str) -> Self {
        Self {
            inner,
            limiter,
            ip,
            direction,
            idle: Box::pin(tokio::time::sleep(IDLE_TIMEOUT)),
        }
    }
}

impl<B> HttpBody for CountedBody<B>
where
    B: HttpBody<Data = Bytes> + Unpin,
    B::Error: Into<BoxError>,
{
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                this.idle.as_mut().reset(Instant::now() + IDLE_TIMEOUT);
                if let Some(data) = frame.data_ref()
                    && !this
                        .limiter
                        .charge(this.ip, u64::try_from(data.len()).unwrap_or(u64::MAX))
                {
                    return Poll::Ready(Some(Err(Box::new(LimitExceeded {
                        direction: this.direction,
                    }))));
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error.into()))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => match this.idle.as_mut().poll(cx) {
                Poll::Ready(()) => Poll::Ready(Some(Err(Box::new(BodyIdle {
                    direction: this.direction,
                })))),
                Poll::Pending => Poll::Pending,
            },
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// A tunnel stream that owns its concurrency permit until the stream drops.
///
/// The hyper client connection (and, after a WebSocket upgrade, the tunnel
/// task) owns this value, so the stream permit cannot be returned while Yamux
/// still counts the stream as open.
struct PermittedStream {
    inner: crate::tunnel::TunnelStream,
    _permit: OwnedSemaphorePermit,
}

impl PermittedStream {
    fn new(inner: crate::tunnel::TunnelStream, permit: OwnedSemaphorePermit) -> Self {
        Self {
            inner,
            _permit: permit,
        }
    }
}

impl AsyncRead for PermittedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PermittedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Tracks the last request-body progress while waiting for response headers.
struct BodyProgress {
    start: Instant,
    last_progress_ms: AtomicU64,
}

impl BodyProgress {
    fn new(start: Instant) -> Self {
        Self {
            start,
            last_progress_ms: AtomicU64::new(0),
        }
    }

    fn record(&self) {
        let elapsed = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last_progress_ms.fetch_max(elapsed, Ordering::Relaxed);
    }

    fn deadline(&self, timeout: Duration) -> Instant {
        let elapsed = Duration::from_millis(self.last_progress_ms.load(Ordering::Relaxed));
        self.start + elapsed + timeout
    }
}

/// Renews [`BodyProgress`] whenever the wrapped request body yields data.
struct ProgressBody<B> {
    inner: B,
    progress: Arc<BodyProgress>,
}

impl<B> ProgressBody<B> {
    fn new(inner: B, progress: Arc<BodyProgress>) -> Self {
        Self { inner, progress }
    }
}

impl<B> HttpBody for ProgressBody<B>
where
    B: HttpBody<Data = Bytes> + Unpin,
    B::Error: Into<BoxError>,
{
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if frame.data_ref().is_some_and(|data| !data.is_empty()) {
                    this.progress.record();
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(error))) => Poll::Ready(Some(Err(error.into()))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Pipes one upgraded WebSocket connection after a 101 answer.
async fn tunnel_upgrade(
    public: OnUpgrade,
    backend: OnUpgrade,
    limiter: TrafficLimiter,
    ip: IpAddr,
) -> std::io::Result<()> {
    let (public, backend) =
        tokio::time::timeout(UPGRADE_TIMEOUT, async { tokio::join!(public, backend) })
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "upgrade timed out"))?;
    let public = public.map_err(|error| std::io::Error::other(error.to_string()))?;
    let backend = backend.map_err(|error| std::io::Error::other(error.to_string()))?;
    let (public_read, public_write) = tokio::io::split(TokioIo::new(public));
    let (backend_read, backend_write) = tokio::io::split(TokioIo::new(backend));
    let activity = Arc::new(Mutex::new(Instant::now()));
    let to_backend = copy_direction(
        public_read,
        backend_write,
        limiter.clone(),
        ip,
        Arc::clone(&activity),
    );
    let to_public = copy_direction(backend_read, public_write, limiter, ip, activity);
    tokio::select! {
        result = to_backend => result,
        result = to_public => result,
    }
}

async fn copy_direction<R, W>(
    mut reader: R,
    mut writer: W,
    limiter: TrafficLimiter,
    ip: IpAddr,
    activity: Arc<Mutex<Instant>>,
) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0_u8; TUNNEL_BUFFER_BYTES];
    let initial_deadline =
        *activity.lock().expect("the activity lock is not poisoned") + IDLE_TIMEOUT;
    let idle = tokio::time::sleep_until(initial_deadline);
    tokio::pin!(idle);
    loop {
        let read = tokio::select! {
            result = reader.read(&mut buffer) => result?,
            () = &mut idle => {
                let next_deadline =
                    *activity.lock().expect("the activity lock is not poisoned") + IDLE_TIMEOUT;
                if Instant::now() >= next_deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "the tunnel was idle",
                    ));
                }
                idle.as_mut().reset(next_deadline);
                continue;
            }
        };
        if read == 0 {
            return Ok(());
        }
        *activity.lock().expect("the activity lock is not poisoned") = Instant::now();
        if !limiter.charge(ip, u64::try_from(read).unwrap_or(u64::MAX)) {
            return Err(std::io::Error::other(
                "the hourly bandwidth limit was reached",
            ));
        }
        tokio::time::timeout(SLOW_WRITE_TIMEOUT, writer.write_all(&buffer[..read]))
            .await
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "a slow tunnel write timed out",
                )
            })??;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_needs_exactly_one_host_header() {
        let mut headers = HeaderMap::new();
        assert!(matches!(single_host(&headers), Ok(None)));
        headers.insert(HOST, HeaderValue::from_static("relay.test"));
        assert_eq!(
            single_host(&headers)
                .expect("one host")
                .expect("a host")
                .to_str()
                .expect("an ASCII host"),
            "relay.test"
        );
        headers.append(HOST, HeaderValue::from_static("other.test"));
        assert!(single_host(&headers).is_err());
    }
}
