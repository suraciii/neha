//! The bridge between a local Worker container and the Local Space.
//!
//! A Worker reaches the Space through this proxy, which listens only on a
//! loopback or Docker-bridge address. It forwards a strict allowlist of Worker
//! and Bot CLI routes, requires the Bearer token the caller already holds, and
//! stamps every request with `Via` and `X-Forwarded-For` so the Space's
//! local-ticket check always refuses a request that came through the bridge.
//! WebSocket upgrades are proxied bidirectionally; every other upgrade is
//! refused.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, RwLock};

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as ClientMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts as _, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::cluster::valid_identifier;
use tokio_tungstenite::tungstenite::Message as UpstreamMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::docker::{loopback_address, split_authority};

/// The value of the `Via` header the bridge stamps on every request.
pub const VIA: &str = "1.1 neha-local-supervisor";

/// The name a Worker container uses to reach the host.
pub const BRIDGE_HOST: &str = "host.docker.internal";

/// The largest message a proxied WebSocket may carry.
///
/// The Worker channel runs on a 64 MiB frame budget; the bridge must not be
/// the smaller hop.
const MAX_WS_MESSAGE: usize = 64 * 1024 * 1024;

/// Where the Local Space is and how a Worker can reach it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalSpace {
    /// The URL injected into a Worker as `NEHA_WORKER_SPACE_URL`.
    pub url: String,
    /// The Host header a Worker sends and the bridge presents.
    pub host: String,
    /// The loopback address the bridge connects to.
    pub upstream: SocketAddr,
}

impl LocalSpace {
    /// Validates the registration a Local Space makes before its first Worker.
    ///
    /// `url` is the origin a container uses — always this bridge — and `host`
    /// is the Space authority a Worker presents. Both are checked here so a
    /// confused or hostile caller cannot turn the bridge into an open proxy.
    pub fn parse(url: &str, host: &str, bridge_port: u16) -> Result<Self, String> {
        let parsed =
            reqwest::Url::parse(url).map_err(|_| "the Space origin is not a URL".to_owned())?;
        if parsed.scheme() != "http" {
            return Err("the Space origin must be an http:// URL".to_owned());
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err("the Space origin must not carry credentials".to_owned());
        }
        if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
            return Err("the Space origin must be an origin with no path".to_owned());
        }
        if parsed.host_str().map(str::to_ascii_lowercase).as_deref() != Some(BRIDGE_HOST) {
            return Err(format!("the Space origin must name {BRIDGE_HOST}"));
        }
        if parsed.port() != Some(bridge_port) {
            return Err(format!(
                "the Space origin must name the bridge port {bridge_port}"
            ));
        }
        let (_, port) = split_authority(host)?;
        if port.is_none() {
            return Err("the Space Host must name its port".to_owned());
        }
        let upstream = loopback_address(host)?;
        Ok(Self {
            url: url.trim_end_matches('/').to_owned(),
            host: host.to_owned(),
            upstream,
        })
    }
}

/// What the allowlist permits for one request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Access {
    /// A plain HTTP request may be forwarded.
    Http,
    /// A WebSocket upgrade is proxied, or a plain GET is forwarded.
    WebSocket,
}

/// The state the bridge and the Supervisor share.
pub struct BridgeState {
    registration: Arc<RwLock<Option<LocalSpace>>>,
    client: reqwest::Client,
}

impl BridgeState {
    /// Builds the bridge around the registration slot the Supervisor writes.
    ///
    /// The client disables proxies: a system `HTTP_PROXY` must never route a
    /// loopback request through another process, and redirects are returned to
    /// the caller instead of being followed to a new origin.
    pub fn new(registration: Arc<RwLock<Option<LocalSpace>>>) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            registration,
            client,
        })
    }

    /// The registration slot the Supervisor and the bridge share.
    #[must_use]
    pub fn registration(&self) -> Arc<RwLock<Option<LocalSpace>>> {
        Arc::clone(&self.registration)
    }
}

/// Builds the bridge router.
pub fn router(state: Arc<BridgeState>) -> Router {
    Router::new().fallback(any(forward)).with_state(state)
}

async fn forward(
    State(state): State<Arc<BridgeState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
) -> Response {
    let Some(space) = state.registration.read().ok().and_then(|slot| slot.clone()) else {
        return failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "the local Space has not registered yet",
            true,
        );
    };
    let (mut parts, body) = request.into_parts();
    if !authorized(&parts.headers) {
        return failure(
            StatusCode::UNAUTHORIZED,
            "the bridge needs a non-empty Bearer token",
            false,
        );
    }
    let path = parts.uri.path().to_owned();
    let method = parts.method.clone();
    let access = match classify(&method, &path) {
        Ok(access) => access,
        Err(()) => {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.bridge.refused",
                reason = "route",
                "the bridge refused a route outside its allowlist"
            );
            return failure(
                StatusCode::FORBIDDEN,
                "the bridge does not forward this route",
                false,
            );
        }
    };
    let upgrade = parts.headers.contains_key(header::UPGRADE);
    if upgrade {
        let websocket = parts
            .headers
            .get(header::UPGRADE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
        if access != Access::WebSocket || !websocket {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.bridge.refused",
                reason = "upgrade",
                "the bridge refused a non-WebSocket upgrade"
            );
            return failure(
                StatusCode::FORBIDDEN,
                "the bridge only proxies WebSocket upgrades on its allowlisted routes",
                false,
            );
        }
        return match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
            Ok(upgrade) => proxy_websocket(state, space, peer, parts, upgrade).await,
            Err(rejection) => rejection.into_response(),
        };
    }
    proxy_http(state, space, peer, method, parts, body).await
}

/// The allowlist of Worker and Bot CLI routes.
fn classify(method: &Method, path: &str) -> Result<Access, ()> {
    let raw = path.strip_prefix('/').ok_or(())?;
    if raw.is_empty() {
        return Err(());
    }
    let segments = raw
        .split('/')
        .map(decode_segment)
        .collect::<Option<Vec<_>>>()
        .ok_or(())?;
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    match segments.as_slice() {
        ["api", "computer", "socket"] | ["api", "computer", "screen"] | ["api", "socket"] => {
            if method == Method::GET {
                Ok(Access::WebSocket)
            } else {
                Err(())
            }
        }
        ["api", "chats", chat, "files"] => {
            if method == Method::POST && valid_identifier(chat) {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "files", id] => {
            if method == Method::GET && valid_identifier(id) {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "library"] => {
            if method == Method::GET {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "export"] => {
            if method == Method::GET {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "board"] | ["api", "bot", "tasks"] | ["api", "bot", "threads"] => {
            if method == Method::GET {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "tasks", task] => {
            if method == Method::GET && valid_identifier(task) {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "threads", thread] => {
            if method == Method::GET && valid_identifier(thread) {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "pages"] => {
            if method == Method::POST {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "pages", page] => {
            if (*method == Method::POST || *method == Method::GET) && valid_identifier(page) {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "messages"] => {
            if method == Method::POST {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "files"] => {
            if method == Method::POST {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "files", id] => {
            if method == Method::GET && valid_identifier(id) {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        ["api", "bot", "audio", "transcribe"] => {
            if method == Method::POST {
                Ok(Access::Http)
            } else {
                Err(())
            }
        }
        _ => Err(()),
    }
}

/// Percent-decodes one path segment, refusing a segment that could change the
/// route after the Space decodes it.
fn decode_segment(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    let text = String::from_utf8(decoded).ok()?;
    if text.is_empty() || text == "." || text == ".." || text.contains(['/', '\\']) {
        return None;
    }
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Whether the request carries a non-empty Bearer credential.
fn authorized(headers: &HeaderMap) -> bool {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some((scheme, token)) = value.split_once(' ') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty()
}

async fn proxy_http(
    state: Arc<BridgeState>,
    space: LocalSpace,
    peer: SocketAddr,
    method: Method,
    parts: axum::http::request::Parts,
    body: Body,
) -> Response {
    let Some(path_and_query) = parts
        .uri
        .path_and_query()
        .map(|path| path.as_str())
        .or(Some("/"))
    else {
        return failure(StatusCode::BAD_REQUEST, "the request has no path", false);
    };
    let url = format!("http://{}{}", space.upstream, path_and_query);
    let headers = match forwarded_headers(&parts.headers, &space, peer.ip()) {
        Ok(headers) => headers,
        Err(error) => return failure(StatusCode::INTERNAL_SERVER_ERROR, &error, false),
    };
    let mut request = state.client.request(method.clone(), &url).headers(headers);
    if method != Method::GET && method != Method::HEAD {
        request = request.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(_) => {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.bridge.unreachable",
                error_kind = "unreachable",
                "the bridge could not reach the local Space"
            );
            return failure(
                StatusCode::BAD_GATEWAY,
                "the bridge could not reach the local Space",
                false,
            );
        }
    };
    let status = response.status();
    let headers = response.headers().clone();
    let mut output = Response::new(Body::from_stream(response.bytes_stream()));
    *output.status_mut() = status;
    for (name, value) in &headers {
        if !is_hop_by_hop(name) && name != header::CONTENT_LENGTH {
            output.headers_mut().append(name.clone(), value.clone());
        }
    }
    output
}

async fn proxy_websocket(
    _state: Arc<BridgeState>,
    space: LocalSpace,
    peer: SocketAddr,
    parts: axum::http::request::Parts,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Some(path_and_query) = parts.uri.path_and_query().map(|path| path.as_str()) else {
        return failure(StatusCode::BAD_REQUEST, "the request has no path", false);
    };
    let mut request =
        match format!("ws://{}{}", space.upstream, path_and_query).into_client_request() {
            Ok(request) => request,
            Err(_) => {
                return failure(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the bridge could not build the upgrade",
                    false,
                );
            }
        };
    let headers = match forwarded_headers(&parts.headers, &space, peer.ip()) {
        Ok(headers) => headers,
        Err(error) => return failure(StatusCode::INTERNAL_SERVER_ERROR, &error, false),
    };
    for (name, value) in &headers {
        // The handshake headers are the client's own; tungstenite generates a
        // matching key and version for the upstream connection.
        if name.as_str().starts_with("sec-websocket-") {
            continue;
        }
        // `into_client_request` already populated `Host` from `space.upstream`
        // (for example `127.0.0.1:<port>`). Replace it instead of appending a
        // duplicate `Host`, so the Space sees only its registered authority.
        if name == header::HOST {
            request.headers_mut().insert(name.clone(), value.clone());
        } else {
            request.headers_mut().append(name.clone(), value.clone());
        }
    }
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE))
        .max_frame_size(Some(MAX_WS_MESSAGE));
    let upstream = match tokio_tungstenite::connect_async_with_config(request, Some(config), false)
        .await
    {
        Ok((upstream, _)) => upstream,
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            let status = response.status();
            let mut rejection = Response::new(Body::from(response.into_body().unwrap_or_default()));
            *rejection.status_mut() = status;
            return rejection;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.bridge.unreachable",
                error = %error,
                "the bridge could not open the upstream WebSocket"
            );
            return failure(
                StatusCode::BAD_GATEWAY,
                "the bridge could not reach the local Space",
                false,
            );
        }
    };
    upgrade
        .max_message_size(MAX_WS_MESSAGE)
        .max_frame_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| pump(socket, upstream))
}

/// Copies messages in both directions until either side closes.
async fn pump(
    client: WebSocket,
    upstream: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) {
    let (mut client_tx, mut client_rx) = client.split();
    let (mut upstream_tx, mut upstream_rx) = upstream.split();
    let to_upstream = async {
        while let Some(Ok(message)) = client_rx.next().await {
            let Some(message) = to_upstream_message(message) else {
                let _ = upstream_tx.send(UpstreamMessage::Close(None)).await;
                return;
            };
            if upstream_tx.send(message).await.is_err() {
                return;
            }
        }
    };
    let to_client = async {
        while let Some(Ok(message)) = upstream_rx.next().await {
            let Some(message) = to_client_message(message) else {
                let _ = client_tx.send(ClientMessage::Close(None)).await;
                return;
            };
            if client_tx.send(message).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = to_upstream => {}
        () = to_client => {}
    }
}

fn to_upstream_message(message: ClientMessage) -> Option<UpstreamMessage> {
    match message {
        ClientMessage::Text(text) => Some(UpstreamMessage::Text(text.as_str().to_owned().into())),
        ClientMessage::Binary(bytes) => Some(UpstreamMessage::Binary(bytes)),
        ClientMessage::Ping(bytes) => Some(UpstreamMessage::Ping(bytes)),
        ClientMessage::Pong(bytes) => Some(UpstreamMessage::Pong(bytes)),
        ClientMessage::Close(_) => None,
    }
}

fn to_client_message(message: UpstreamMessage) -> Option<ClientMessage> {
    match message {
        UpstreamMessage::Text(text) => Some(ClientMessage::Text(text.as_str().to_owned().into())),
        UpstreamMessage::Binary(bytes) => Some(ClientMessage::Binary(bytes)),
        UpstreamMessage::Ping(bytes) => Some(ClientMessage::Ping(bytes)),
        UpstreamMessage::Pong(bytes) => Some(ClientMessage::Pong(bytes)),
        UpstreamMessage::Close(_) => None,
        UpstreamMessage::Frame(_) => None,
    }
}

/// Builds the headers the Space receives.
///
/// Hop-by-hop headers and every proxy marker the caller sent are dropped, then
/// the bridge stamps its own `Via` and the container's peer address. The Host
/// is the Space authority, never the bridge's own.
fn forwarded_headers(
    incoming: &HeaderMap,
    space: &LocalSpace,
    peer: IpAddr,
) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (name, value) in incoming {
        if is_hop_by_hop(name)
            || is_proxy_marker(name)
            || name == header::HOST
            || name == header::CONTENT_LENGTH
            || name.as_str().starts_with("sec-websocket-")
            || name == header::EXPECT
        {
            continue;
        }
        headers.append(name.clone(), value.clone());
    }
    headers.insert(
        header::HOST,
        HeaderValue::from_str(&space.host)
            .map_err(|_| "the Space Host is not a header value".to_owned())?,
    );
    headers.insert(header::VIA, HeaderValue::from_static(VIA));
    headers.insert(
        "x-forwarded-for",
        HeaderValue::from_str(&peer.to_string())
            .map_err(|_| "the container address is not a header value".to_owned())?,
    );
    Ok(headers)
}

fn is_hop_by_hop(name: &axum::http::HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

/// Headers a proxy adds; the bridge always replaces them.
fn is_proxy_marker(name: &axum::http::HeaderName) -> bool {
    matches!(
        name.as_str(),
        "forwarded"
            | "via"
            | "x-forwarded-for"
            | "x-forwarded-host"
            | "x-forwarded-proto"
            | "x-real-ip"
    )
}

fn failure(status: StatusCode, message: &str, retry: bool) -> Response {
    let mut response = (status, axum::Json(serde_json::json!({"error": message}))).into_response();
    if retry {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";

    fn space() -> LocalSpace {
        LocalSpace::parse("http://host.docker.internal:8790", "localhost:7337", 8790).unwrap()
    }

    #[test]
    fn the_allowlist_is_exact_and_refuses_management_routes() {
        for (method, path) in [
            (Method::GET, "/api/computer/socket"),
            (Method::GET, "/api/computer/screen"),
            (Method::GET, "/api/socket"),
            (
                Method::POST,
                "/api/chats/01a22339-d491-72c4-96c4-aa076e308e2e/files",
            ),
            (
                Method::GET,
                "/api/files/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (Method::GET, "/api/bot/library"),
            (Method::GET, "/api/bot/export"),
            (Method::GET, "/api/bot/board"),
            (Method::GET, "/api/bot/tasks"),
            (Method::GET, "/api/bot/threads"),
            (
                Method::GET,
                "/api/bot/tasks/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (
                Method::GET,
                "/api/bot/threads/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (Method::POST, "/api/bot/pages"),
            (
                Method::GET,
                "/api/bot/pages/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (
                Method::POST,
                "/api/bot/pages/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (Method::POST, "/api/bot/messages"),
            (Method::POST, "/api/bot/files"),
            (Method::POST, "/api/bot/audio/transcribe"),
            (
                Method::GET,
                "/api/bot/files/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
        ] {
            assert!(
                classify(&method, path).is_ok(),
                "{method} {path} is allowlisted"
            );
        }
        for (method, path) in [
            (Method::POST, "/api/computer/ticket"),
            (Method::POST, "/api/computer/pair"),
            (Method::POST, "/api/computers/pair"),
            (Method::POST, "/api/computers/pair/device"),
            (Method::GET, "/api/login"),
            (Method::POST, "/api/login"),
            (Method::GET, "/api/host/secrets"),
            (Method::GET, "/api/me"),
            (Method::GET, "/api/files"),
            (
                Method::POST,
                "/api/files/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (Method::GET, "/api/bot/pages"),
            (Method::POST, "/api/computer/socket"),
            (Method::POST, "/api/bot/board"),
            (Method::POST, "/api/bot/tasks"),
            (Method::POST, "/api/bot/threads"),
            (Method::DELETE, "/api/bot/threads"),
            (Method::GET, "/api/bot/tasks/not-an-id"),
            (
                Method::DELETE,
                "/api/bot/tasks/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (Method::GET, "/api/bot/threads/not-an-id"),
            (
                Method::DELETE,
                "/api/bot/files/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (Method::GET, "/api/files/not-an-id"),
            (Method::GET, "/api/files/../computer/ticket"),
            (Method::GET, "/api/files/%2e%2e/computer/ticket"),
            (Method::GET, "/api/files/%2Fapi%2Fcomputer%2Fticket"),
            (
                Method::GET,
                "/api/files/01a22339-d491-72c4-96c4-aa076e308e2e/",
            ),
            (
                Method::GET,
                "//api/files/01a22339-d491-72c4-96c4-aa076e308e2e",
            ),
            (Method::GET, "/api/files"),
        ] {
            assert!(
                classify(&method, path).is_err(),
                "{method} {path} must be refused"
            );
        }
    }

    #[test]
    fn the_registered_origin_must_be_this_bridge_and_a_loopback_space() {
        let parsed =
            LocalSpace::parse("http://host.docker.internal:8790", "localhost:7337", 8790).unwrap();
        assert_eq!(parsed.url, "http://host.docker.internal:8790");
        assert_eq!(parsed.upstream, "127.0.0.1:7337".parse().unwrap());

        let local_sub = LocalSpace::parse(
            "http://host.docker.internal:8790",
            "neha-4b62d9ce7d98c7fc.localhost:7337",
            8790,
        )
        .unwrap();
        assert_eq!(local_sub.host, "neha-4b62d9ce7d98c7fc.localhost:7337");
        assert_eq!(local_sub.upstream, "127.0.0.1:7337".parse().unwrap());

        for (url, host) in [
            ("https://host.docker.internal:8790", "localhost:7337"),
            ("http://example.com:8790", "localhost:7337"),
            ("http://host.docker.internal:8791", "localhost:7337"),
            ("http://host.docker.internal:8790/path", "localhost:7337"),
            ("http://host.docker.internal:8790", "localhost"),
            ("http://host.docker.internal:8790", "example.com:7337"),
            ("http://host.docker.internal:8790", "192.168.1.2:7337"),
            (
                "http://user:pass@host.docker.internal:8790",
                "localhost:7337",
            ),
        ] {
            assert!(
                LocalSpace::parse(url, host, 8790).is_err(),
                "{url} with {host} must be refused"
            );
        }
    }

    #[test]
    fn the_bridge_stamps_its_own_markers_and_clears_the_callers() {
        let mut incoming = HeaderMap::new();
        incoming.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer worker-token"),
        );
        incoming.insert(
            header::HOST,
            HeaderValue::from_static("host.docker.internal:8790"),
        );
        incoming.insert(header::CONTENT_LENGTH, HeaderValue::from_static("12"));
        incoming.insert("forwarded", HeaderValue::from_static("for=1.2.3.4"));
        incoming.insert("via", HeaderValue::from_static("1.1 caller"));
        incoming.insert("x-real-ip", HeaderValue::from_static("1.2.3.4"));
        incoming.insert("x-forwarded-for", HeaderValue::from_static("1.2.3.4"));
        incoming.insert("x-forwarded-host", HeaderValue::from_static("evil"));
        incoming.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        incoming.insert("content-type", HeaderValue::from_static("application/json"));
        incoming.insert("sec-websocket-key", HeaderValue::from_static("client-key"));

        let headers =
            forwarded_headers(&incoming, &space(), "172.29.0.9".parse().unwrap()).unwrap();
        assert_eq!(headers.get(header::HOST).unwrap(), "localhost:7337");
        assert_eq!(headers.get(header::VIA).unwrap(), VIA);
        assert_eq!(headers.get("x-forwarded-for").unwrap(), "172.29.0.9");
        assert!(!headers.contains_key("forwarded"));
        assert!(!headers.contains_key("x-real-ip"));
        assert!(!headers.contains_key("x-forwarded-host"));
        assert!(!headers.contains_key("x-forwarded-proto"));
        assert!(!headers.contains_key(header::CONTENT_LENGTH));
        assert!(!headers.contains_key("sec-websocket-key"));
        assert_eq!(
            headers.get(header::AUTHORIZATION).unwrap(),
            "Bearer worker-token"
        );
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "application/json"
        );
    }

    #[test]
    fn only_a_non_empty_bearer_credential_passes() {
        for value in ["Bearer token", "bearer token", "BEARER token"] {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            assert!(authorized(&headers), "{value}");
        }
        for value in ["Bearer", "Bearer ", "Basic token", "token", ""] {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, HeaderValue::from_str(value).unwrap());
            assert!(!authorized(&headers), "{value}");
        }
        assert!(!authorized(&HeaderMap::new()));
    }

    #[test]
    fn a_chat_identifier_is_required_for_the_file_route() {
        assert!(classify(&Method::POST, &format!("/api/chats/{CHAT}/files")).is_ok());
        assert!(classify(&Method::POST, "/api/chats/chat/files").is_err());
    }

    // The end-to-end bridge tests run real sockets: the proxy's behavior is
    // header injection and upgrade plumbing, which a router-only test cannot
    // observe.
    mod end_to_end {
        use super::*;
        use std::sync::Mutex;

        use axum::body::Bytes;
        use axum::extract::ws::{Message, WebSocketUpgrade};
        use axum::routing::{any, get};

        #[derive(Clone, Default)]
        struct Seen {
            headers: Arc<Mutex<Option<HeaderMap>>>,
            body: Arc<Mutex<Option<Bytes>>>,
        }

        async fn echo(
            State(seen): State<Seen>,
            ConnectInfo(_peer): ConnectInfo<SocketAddr>,
            request: Request,
        ) -> Response {
            let (parts, body) = request.into_parts();
            *seen.headers.lock().unwrap() = Some(parts.headers.clone());
            let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
            *seen.body.lock().unwrap() = Some(bytes.clone());
            (StatusCode::OK, bytes).into_response()
        }

        async fn upgrade_echo(
            State(seen): State<Seen>,
            headers: HeaderMap,
            upgrade: WebSocketUpgrade,
        ) -> Response {
            *seen.headers.lock().unwrap() = Some(headers);
            upgrade.on_upgrade(|mut socket| async move {
                while let Some(Ok(message)) = socket.recv().await {
                    let reply = match message {
                        Message::Text(text) => Message::Text(text),
                        Message::Binary(bytes) => Message::Binary(bytes),
                        Message::Ping(bytes) => Message::Ping(bytes),
                        Message::Pong(bytes) => Message::Pong(bytes),
                        Message::Close(_) => break,
                    };
                    if socket.send(reply).await.is_err() {
                        break;
                    }
                }
            })
        }

        async fn spawn_upstream(seen: Seen) -> (SocketAddr, tokio::task::JoinHandle<()>) {
            let app = Router::new()
                .route("/api/computer/screen", get(echo))
                .route("/api/computer/socket", any(upgrade_echo))
                .route("/api/files/{id}", get(echo))
                .route("/api/bot/messages", any(echo))
                .with_state(seen);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                .unwrap();
            });
            (address, task)
        }

        async fn spawn_bridge(
            registration: Arc<RwLock<Option<LocalSpace>>>,
        ) -> (SocketAddr, tokio::task::JoinHandle<()>) {
            let state = Arc::new(BridgeState::new(registration).unwrap());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                axum::serve(
                    listener,
                    router(state).into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                .unwrap();
            });
            (address, task)
        }

        fn register(upstream: SocketAddr, bridge_port: u16) -> LocalSpace {
            LocalSpace::parse(
                &format!("http://host.docker.internal:{bridge_port}"),
                &format!("localhost:{}", upstream.port()),
                bridge_port,
            )
            .unwrap()
        }

        #[tokio::test]
        async fn a_worker_request_reaches_the_space_with_bridge_markers() {
            let seen = Seen::default();
            let (upstream, upstream_task) = spawn_upstream(seen.clone()).await;
            let registration = Arc::new(RwLock::new(Some(register(upstream, 8790))));
            let (bridge, bridge_task) = spawn_bridge(registration).await;

            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let response = client
                .get(format!("http://{bridge}/api/computer/screen?view=1"))
                .header(header::AUTHORIZATION, "Bearer worker-token")
                .header(header::HOST, "host.docker.internal:8790")
                .header("x-real-ip", "10.9.9.9")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);

            let headers = seen.headers.lock().unwrap().clone().unwrap();
            assert_eq!(
                headers.get(header::HOST).unwrap(),
                format!("localhost:{}", upstream.port()).as_str()
            );
            assert_eq!(headers.get(header::VIA).unwrap(), VIA);
            assert_eq!(headers.get("x-forwarded-for").unwrap(), "127.0.0.1");
            assert!(!headers.contains_key("x-real-ip"));
            assert_eq!(
                headers.get(header::AUTHORIZATION).unwrap(),
                "Bearer worker-token"
            );

            bridge_task.abort();
            upstream_task.abort();
        }

        #[tokio::test]
        async fn a_post_body_reaches_the_space_unchanged() {
            let seen = Seen::default();
            let (upstream, upstream_task) = spawn_upstream(seen.clone()).await;
            let registration = Arc::new(RwLock::new(Some(register(upstream, 8790))));
            let (bridge, bridge_task) = spawn_bridge(registration).await;

            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let payload = br#"{"text":"file ready"}"#.to_vec();
            let response = client
                .post(format!("http://{bridge}/api/bot/messages"))
                .header(header::AUTHORIZATION, "Bearer bot-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(payload.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                seen.body.lock().unwrap().as_deref(),
                Some(payload.as_slice())
            );
            assert_eq!(
                seen.headers
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .get(header::CONTENT_TYPE)
                    .unwrap(),
                "application/json"
            );

            bridge_task.abort();
            upstream_task.abort();
        }

        #[tokio::test]
        async fn the_bridge_refuses_management_routes_and_missing_tokens() {
            let seen = Seen::default();
            let (upstream, upstream_task) = spawn_upstream(seen).await;
            let registration = Arc::new(RwLock::new(Some(register(upstream, 8790))));
            let (bridge, bridge_task) = spawn_bridge(registration).await;

            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let ticket = client
                .post(format!("http://{bridge}/api/computer/ticket"))
                .header(header::AUTHORIZATION, "Bearer token")
                .send()
                .await
                .unwrap();
            assert_eq!(ticket.status(), StatusCode::FORBIDDEN);

            let host = client
                .get(format!("http://{bridge}/api/host/secrets"))
                .header(header::AUTHORIZATION, "Bearer token")
                .send()
                .await
                .unwrap();
            assert_eq!(host.status(), StatusCode::FORBIDDEN);

            let no_token = client
                .get(format!("http://{bridge}/api/computer/screen"))
                .send()
                .await
                .unwrap();
            assert_eq!(no_token.status(), StatusCode::UNAUTHORIZED);

            let upgrade = client
                .get(format!("http://{bridge}/api/computer/screen"))
                .header(header::AUTHORIZATION, "Bearer token")
                .header(header::CONNECTION, "Upgrade")
                .header(header::UPGRADE, "h2c")
                .send()
                .await
                .unwrap();
            assert_eq!(upgrade.status(), StatusCode::FORBIDDEN);

            bridge_task.abort();
            upstream_task.abort();
        }

        #[tokio::test]
        async fn an_unregistered_bridge_is_retryable() {
            let registration = Arc::new(RwLock::new(None));
            let (bridge, bridge_task) = spawn_bridge(registration).await;
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let response = client
                .get(format!("http://{bridge}/api/computer/screen"))
                .header(header::AUTHORIZATION, "Bearer token")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers().get(header::RETRY_AFTER).unwrap(), "1");
            bridge_task.abort();
        }

        #[tokio::test]
        async fn a_websocket_is_proxied_in_both_directions() {
            let seen = Seen::default();
            let (upstream, upstream_task) = spawn_upstream(seen.clone()).await;
            let host = format!("neha-4b62d9ce7d98c7fc.localhost:{}", upstream.port());
            let registered =
                LocalSpace::parse("http://host.docker.internal:8790", &host, 8790).unwrap();
            let registration = Arc::new(RwLock::new(Some(registered)));
            let (bridge, bridge_task) = spawn_bridge(registration).await;

            let mut request = format!("ws://{bridge}/api/computer/socket")
                .into_client_request()
                .unwrap();
            request.headers_mut().insert(
                header::AUTHORIZATION,
                "Bearer worker-token".parse().unwrap(),
            );
            let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
            let upstream_headers = seen.headers.lock().unwrap().clone().unwrap();
            let hosts: Vec<&str> = upstream_headers
                .get_all(header::HOST)
                .iter()
                .map(|value| value.to_str().unwrap())
                .collect();
            assert_eq!(
                hosts,
                vec![host.as_str()],
                "WebSocket upgrade must send exactly one Host header matching the registered Space authority"
            );
            assert_eq!(upstream_headers.get(header::VIA).unwrap(), VIA);
            assert_eq!(
                upstream_headers.get("x-forwarded-for").unwrap(),
                "127.0.0.1"
            );

            socket
                .send(UpstreamMessage::Text("hello".to_owned().into()))
                .await
                .unwrap();
            let reply = socket.next().await.unwrap().unwrap();
            assert_eq!(reply, UpstreamMessage::Text("hello".to_owned().into()));

            socket
                .send(UpstreamMessage::Binary(Bytes::from_static(&[1, 2, 3])))
                .await
                .unwrap();
            let reply = socket.next().await.unwrap().unwrap();
            assert_eq!(
                reply,
                UpstreamMessage::Binary(Bytes::from_static(&[1, 2, 3]))
            );
            let _ = socket.close(None).await;

            bridge_task.abort();
            upstream_task.abort();
        }
    }
}
