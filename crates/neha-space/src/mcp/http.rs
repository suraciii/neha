//! The Model Context Protocol client for the Streamable HTTP transport.
//!
//! A server is reached at one HTTPS URL, or HTTP on a loopback address. Each
//! JSON-RPC message is one POST; an answer is a JSON document or the first
//! matching event in an event stream. The `initialize` answer names the session
//! later requests carry, and the protocol revision header starts only after
//! that handshake. One client shares a connection pool and request-id sequence.
//!
//! The request timeout covers the whole exchange, including reading an event
//! stream. A failed exchange is returned once: this layer adds no retry. The
//! parent module owns the protocol types, pagination, and answer decoding
//! shared with stdio.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tracing::Instrument as _;

use crate::net::{EgressResolver, destination_is_allowed};

use super::{
    APP_MIME_TYPE, MAX_ANSWER_BYTES, McpAnswer, McpError, McpResource, McpTool, PROTOCOL_VERSION,
    ToolPages, UI_EXTENSION, answer_from_json, header_class, malformed, protocol_error,
    resource_from_answer,
};

/// The header a server names the session it made for the client.
const SESSION_ID_HEADER: &str = "Mcp-Session-Id";

/// The header a client names the protocol revision it speaks.
const PROTOCOL_VERSION_HEADER: &str = "MCP-Protocol-Version";

/// How long one request may wait for its answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// One MCP server the Space may call.
///
/// A client is one use: [`McpClient::open`] performs the handshake, and
/// [`McpClient::tools`] and [`McpClient::call`] work only after it.
pub struct McpClient {
    /// The server's address: HTTPS anywhere, or HTTP on a loopback address.
    url: reqwest::Url,
    /// The bearer token the server requires, when the Space has one.
    credential: Option<String>,
    /// The one connection pool every request of this use shares.
    http: reqwest::Client,
    /// The next JSON-RPC request id.
    next_id: u64,
    /// The session the server named in its `initialize` answer.
    session_id: Option<String>,
    /// Whether the handshake settled the protocol revision.
    negotiated: bool,
    /// Whether the handshake completed.
    opened: bool,
    /// How long one request may wait for its answer.
    timeout: Duration,
    /// Fixed headers a package configures for this server.
    headers: reqwest::header::HeaderMap,
}

impl McpClient {
    /// Builds a client for one server address and an optional bearer token.
    ///
    /// The address is HTTPS, or HTTP on a loopback address: a server on the
    /// Space's own machine needs no certificate, and any other server is
    /// called over HTTPS.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the address is empty, invalid, or
    /// does not meet that rule.
    pub fn new(url: &str, credential: Option<&str>) -> Result<Self, McpError> {
        let url = reqwest::Url::parse(url.trim())
            .map_err(|_| protocol_error("the MCP server URL is not valid"))?;
        let allowed = match url.scheme() {
            "https" => url.has_host(),
            "http" => is_loopback(&url),
            _ => false,
        };
        // reqwest connects IP literals without calling the DNS resolver.
        if !allowed
            || (crate::hosting::is_multi_space()
                && !destination_is_allowed(url.host_str().unwrap_or_default(), false))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(protocol_error(
                "the MCP server URL must be https://, or http:// on a loopback address, and carry no credentials or fragment",
            ));
        }
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            // A redirect could leave the address rule behind; a server answers
            // where it was connected.
            .redirect(reqwest::redirect::Policy::none());
        if crate::hosting::is_multi_space() {
            // A proxy would resolve the destination outside the policy.
            builder = builder.no_proxy().dns_resolver(Arc::new(EgressResolver {
                allow_loopback: false,
            }));
        }
        let http = builder
            .build()
            .map_err(|_| unreachable_error("the HTTP client could not be built"))?;

        Ok(Self {
            url,
            credential: credential
                .filter(|token| !token.is_empty())
                .map(str::to_owned),
            http,
            next_id: 1,
            session_id: None,
            negotiated: false,
            opened: false,
            timeout: REQUEST_TIMEOUT,
            headers: reqwest::header::HeaderMap::new(),
        })
    }

    /// Adds the fixed headers a package configures.
    ///
    /// The headers are visible package data. Only a header the Space neither
    /// owns nor treats as a credential is kept: a credential still comes only
    /// from the Vault, and a name the client generates is written last, so a
    /// configured value can neither duplicate nor override it.
    #[must_use]
    pub fn with_headers(mut self, headers: &std::collections::BTreeMap<String, String>) -> Self {
        for (name, value) in headers {
            if header_class(name).is_some() {
                continue;
            }
            if let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(name.as_bytes()),
                reqwest::header::HeaderValue::from_str(value),
            ) {
                self.headers.insert(name, value);
            }
        }
        self
    }

    /// The headers of one request.
    ///
    /// The configured headers are visible package data; every header this
    /// client sets for the framing, the protocol, the session, or the
    /// credential is inserted last: an insert replaces a configured header of
    /// the same name instead of appending a second value, so a configured
    /// value cannot duplicate or override one of them.
    fn request_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in &self.headers {
            headers.insert(name.clone(), value.clone());
        }
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        if self.negotiated {
            headers.insert(
                PROTOCOL_VERSION_HEADER,
                HeaderValue::from_static(PROTOCOL_VERSION),
            );
        }
        if let Some(session) = &self.session_id
            && let Ok(value) = HeaderValue::from_str(session)
        {
            headers.insert(SESSION_ID_HEADER, value);
        }
        if let Some(credential) = &self.credential
            && let Ok(value) = HeaderValue::from_str(&format!("Bearer {credential}"))
        {
            headers.insert(AUTHORIZATION, value);
        }
        crate::diagnostics::inject_headers(&mut headers);
        headers
    }

    /// Uses another request timeout, for a caller that shows a status rather
    /// than waiting for an answer.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Performs the `initialize` handshake and the `notifications/initialized`
    /// notification.
    ///
    /// Call it once, before [`McpClient::tools`] or [`McpClient::call`].
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Unreachable`] when the server cannot be reached,
    /// [`McpError::NotConnected`] when it refuses the credential, and
    /// [`McpError::Protocol`] when its answer does not finish the handshake.
    pub async fn open(&mut self) -> Result<(), McpError> {
        if self.opened {
            return Ok(());
        }
        // The extension tells a server this host renders an app's HTML; a
        // server that offers none still answers the handshake.
        let mut extensions = serde_json::Map::new();
        extensions.insert(
            UI_EXTENSION.to_owned(),
            json!({"mimeTypes": [APP_MIME_TYPE]}),
        );
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"extensions": extensions},
            "clientInfo": {
                "name": "neha",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        let answer = self.rpc("initialize", Some(params)).await?;
        let negotiated = answer
            .result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                protocol_error("the MCP server's handshake named no protocol version")
            })?;
        if negotiated != PROTOCOL_VERSION {
            return Err(protocol_error(
                "the MCP server speaks a protocol version this Space does not",
            ));
        }
        self.session_id = answer.session_id;
        self.negotiated = true;
        self.notify("notifications/initialized").await?;
        self.opened = true;
        Ok(())
    }

    /// Lists every tool the server offers, following `nextCursor` pagination.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the client is not open or the
    /// server's answer does not fit the protocol, and the transport failures
    /// [`McpClient::open`] reports.
    pub async fn tools(&mut self) -> Result<Vec<McpTool>, McpError> {
        self.tools_inner().await
    }

    async fn tools_inner(&mut self) -> Result<Vec<McpTool>, McpError> {
        self.require_open()?;
        let mut pages = ToolPages::new();
        loop {
            let answer = self.rpc("tools/list", Some(pages.params())).await?;
            if !pages.accept(&answer.result)? {
                return Ok(pages.into_tools());
            }
        }
    }

    /// Calls one tool by its original name.
    ///
    /// A tool result with `isError: true` is a normal call: it returns an
    /// [`McpAnswer`] whose `is_error` is true.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the client is not open or the
    /// server's answer does not fit the protocol, and the transport failures
    /// [`McpClient::open`] reports.
    pub async fn call(&mut self, tool: &str, arguments: &Value) -> Result<McpAnswer, McpError> {
        self.require_open()?;
        let params = json!({"name": tool, "arguments": arguments});
        let answer = self.rpc("tools/call", Some(params)).await?;
        answer_from_json(&answer.result)
    }

    /// Reads one resource by its URI.
    ///
    /// The answer's `contents` may hold more than one resource; only the
    /// entries that name the requested URI count, and exactly one must.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the client is not open, the server's
    /// answer does not fit the protocol, or the resource it answers is larger
    /// than this client reads.
    pub async fn read_resource(&mut self, uri: &str) -> Result<McpResource, McpError> {
        self.require_open()?;
        let params = json!({"uri": uri});
        let answer = self.rpc("resources/read", Some(params)).await?;
        resource_from_answer(uri, &answer.result)
    }

    /// Rejects a call that comes before the handshake.
    fn require_open(&self) -> Result<(), McpError> {
        if self.opened {
            Ok(())
        } else {
            Err(protocol_error("the MCP client has not been opened"))
        }
    }

    /// Sends one JSON-RPC request and returns the answer to its id.
    async fn rpc(&mut self, method: &str, params: Option<Value>) -> Result<Reply, McpError> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let span = tracing::info_span!(
            target: "neha::mcp",
            "mcp.call",
            method,
            transport = "http",
            otel.kind = "client",
        );
        let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(mut params) = params {
            span.in_scope(|| crate::diagnostics::inject_json_meta(&mut params));
            message["params"] = params;
        }

        let result = match tokio::time::timeout(self.timeout, self.exchange(&message, id))
            .instrument(span.clone())
            .await
        {
            Ok(answer) => answer,
            Err(_) => Err(unreachable_error("the server did not answer in time")),
        };
        crate::metrics::install().mcp_call(if result.is_ok() { "ok" } else { "failed" });
        span.in_scope(|| match &result {
            Ok(_) => tracing::debug!(target: "neha::mcp", event = "mcp.call", outcome = "ok", "an MCP call answered"),
            Err(error) => tracing::warn!(target: "neha::mcp", event = "mcp.call", outcome = "failed", error_kind = mcp_error_kind(error), "an MCP call failed"),
        });
        result
    }

    /// Sends one JSON-RPC notification and accepts any success status.
    async fn notify(&self, method: &str) -> Result<(), McpError> {
        let message = json!({"jsonrpc": "2.0", "method": method});
        match tokio::time::timeout(self.timeout, self.send(&message)).await {
            Ok(response) => ensure_success(response?.status().as_u16()),
            Err(_) => Err(unreachable_error("the server did not answer in time")),
        }
    }

    /// Sends one JSON-RPC message.
    async fn send(&self, message: &Value) -> Result<reqwest::Response, McpError> {
        self.start(message)
            .send()
            .await
            .map_err(|_| unreachable_error("the MCP server could not be reached"))
    }

    /// Builds the POST for one JSON-RPC message.
    fn start(&self, message: &Value) -> reqwest::RequestBuilder {
        self.http
            .post(self.url.clone())
            .headers(self.request_headers())
            .json(message)
    }

    /// Sends one request and reads the answer to its id.
    async fn exchange(&self, message: &Value, id: u64) -> Result<Reply, McpError> {
        let response = self.send(message).await?;
        ensure_success(response.status().as_u16())?;
        // Read the headers before the body consumes the response.
        let session_id = header(&response, SESSION_ID_HEADER);
        let content_type = header(&response, CONTENT_TYPE);
        let result = self
            .read_answer(response, content_type.as_deref(), id)
            .await?;

        Ok(Reply { session_id, result })
    }

    /// Reads the JSON-RPC answer carried by one HTTP response.
    async fn read_answer(
        &self,
        response: reqwest::Response,
        content_type: Option<&str>,
        id: u64,
    ) -> Result<Value, McpError> {
        // A server may name its media type with parameters or in another case.
        let content_type = content_type.unwrap_or_default().to_ascii_lowercase();
        if content_type.starts_with("text/event-stream") {
            self.read_event_stream(response, id).await
        } else if content_type.contains("json") {
            let body = read_answer_body(response).await?;
            let answer = serde_json::from_slice(&body)
                .map_err(|_| protocol_error("the MCP server's answer is not JSON"))?;
            let message = matching_message(answer, id).ok_or_else(|| {
                protocol_error("the MCP server's answer did not match the request")
            })?;
            self.response_result(&message)
        } else {
            Err(protocol_error(
                "the MCP server's answer has an unknown content type",
            ))
        }
    }

    /// Reads the first event of an event stream that answers `id`.
    async fn read_event_stream(
        &self,
        response: reqwest::Response,
        id: u64,
    ) -> Result<Value, McpError> {
        let mut chunks = response.bytes_stream();
        let mut pending = Vec::new();
        let mut received = 0_usize;
        // Where the next search for an event end starts: rescanning a whole
        // buffer on every chunk would be quadratic within the body limit.
        let mut scanned = 0_usize;
        loop {
            while let Some((end, separator)) = event_end(&pending, scanned) {
                let event = pending[..end].to_vec();
                pending.drain(..end + separator);
                scanned = 0;
                if let Some(message) = matching_event(&event, id) {
                    return self.response_result(&message);
                }
            }
            // A separator can start up to three bytes before the last byte.
            scanned = pending.len().saturating_sub(3);
            match chunks.next().await {
                Some(Ok(chunk)) => {
                    received = received.saturating_add(chunk.len());
                    if received > MAX_ANSWER_BYTES {
                        return Err(protocol_error("the server's answer is too large"));
                    }
                    pending.extend_from_slice(&chunk);
                }
                Some(Err(_)) => {
                    return Err(unreachable_error("the MCP server closed the connection"));
                }
                None => {
                    return Err(protocol_error(
                        "the MCP server closed the stream without answering",
                    ));
                }
            }
        }
    }

    /// Returns the result of one JSON-RPC answer, or the error it reported.
    fn response_result(&self, message: &Value) -> Result<Value, McpError> {
        let object = message.as_object().ok_or_else(malformed)?;
        if let Some(error) = object.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the server reported an error");
            let message = self.redact(message);
            return Err(protocol_error(&format!(
                "the MCP server reported an error: {message}"
            )));
        }

        object.get("result").cloned().ok_or_else(malformed)
    }

    /// Removes the credential from text a server supplied.
    fn redact(&self, text: &str) -> String {
        match &self.credential {
            Some(credential) => text.replace(credential.as_str(), "[redacted]"),
            None => text.to_owned(),
        }
    }
}

/// The answer to one JSON-RPC request.
struct Reply {
    /// The session the server named, when this answer named one.
    session_id: Option<String>,
    /// The answer's `result`.
    result: Value,
}

/// Names an MCP failure without its display text.
fn mcp_error_kind(error: &McpError) -> &'static str {
    match error {
        McpError::Unreachable(_) => "unreachable",
        McpError::NotConnected { .. } => "not_connected",
        McpError::Protocol(_) => "protocol",
    }
}

/// Whether a URL's host is the Space's own machine.
fn is_loopback(url: &reqwest::Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback()),
        None => false,
    }
}

/// The first text header of a response, under its canonical name.
fn header<K: reqwest::header::AsHeaderName>(
    response: &reqwest::Response,
    name: K,
) -> Option<String> {
    response
        .headers()
        .get(name)?
        .to_str()
        .ok()
        .map(str::to_owned)
}

/// Rejects an HTTP status that is not a success.
fn ensure_success(status: u16) -> Result<(), McpError> {
    if (200..300).contains(&status) {
        Ok(())
    } else if matches!(status, 401 | 403) {
        Err(McpError::NotConnected { status })
    } else {
        Err(protocol_error(&format!(
            "the MCP server answered with HTTP {status}"
        )))
    }
}

/// Reads one response body, refusing to buffer more than [`MAX_ANSWER_BYTES`].
async fn read_answer_body(response: reqwest::Response) -> Result<Vec<u8>, McpError> {
    let mut body = Vec::new();
    if let Some(length) = response.content_length() {
        if length > MAX_ANSWER_BYTES as u64 {
            return Err(protocol_error("the server's answer is too large"));
        }
        body.reserve(length as usize);
    }
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| unreachable_error("the MCP server closed the connection"))?;
        if body.len().saturating_add(chunk.len()) > MAX_ANSWER_BYTES {
            return Err(protocol_error("the server's answer is too large"));
        }
        body.extend_from_slice(&chunk);
    }

    Ok(body)
}

/// The end of the first complete event in a stream buffer at or after `from`,
/// and the length of the blank line that ends it.
fn event_end(buffer: &[u8], from: usize) -> Option<(usize, usize)> {
    (from..buffer.len()).find_map(|start| {
        let rest = &buffer[start..];
        let length = if rest.starts_with(b"\r\n\r\n") {
            4
        } else if rest.starts_with(b"\n\n") || rest.starts_with(b"\r\r") {
            2
        } else {
            return None;
        };
        Some((start, length))
    })
}

/// The first JSON-RPC message in one event whose id is the request's.
fn matching_event(event: &[u8], id: u64) -> Option<Value> {
    let text = std::str::from_utf8(event).ok()?;
    let mut data = String::new();
    // An event's field lines end with CR, LF, or CRLF.
    for line in text.split(['\r', '\n']) {
        let Some(rest) = line.strip_prefix("data:") else {
            continue;
        };
        if !data.is_empty() {
            data.push('\n');
        }
        data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
    }
    if data.is_empty() {
        return None;
    }

    matching_message(serde_json::from_str(&data).ok()?, id)
}

/// The JSON-RPC message in an answer that carries the request's id.
fn matching_message(answer: Value, id: u64) -> Option<Value> {
    let expected = Value::from(id);
    // A server-initiated request may carry any id, so only an answer with a
    // result or an error answers this client.
    let is_answer = |message: &Value| {
        message.get("id") == Some(&expected)
            && (message.get("result").is_some() || message.get("error").is_some())
    };
    match answer {
        Value::Array(messages) => messages.into_iter().find(|message| is_answer(message)),
        message if is_answer(&message) => Some(message),
        _ => None,
    }
}

/// Builds a [`McpError::Unreachable`].
fn unreachable_error(message: &str) -> McpError {
    McpError::Unreachable(message.to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, StatusCode, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    use super::{McpClient, McpError};
    use crate::mcp::{
        APP_MIME_TYPE, DEFAULT_APP_CSP, MAX_ANSWER_BYTES, McpContent, PROTOCOL_VERSION, UiCsp,
    };

    /// The session id the fake server names in its handshake.
    const SESSION: &str = "session-1";

    /// One request the fake server received.
    #[derive(Clone)]
    struct Received {
        message: Value,
        headers: HeaderMap,
    }

    type Log = Arc<Mutex<Vec<Received>>>;

    /// What the fake server answers one request.
    type Answer = Arc<dyn Fn(&Value, &HeaderMap) -> Response + Send + Sync>;

    fn log() -> Log {
        Arc::new(Mutex::new(Vec::new()))
    }

    fn received(log: &Log) -> Vec<Received> {
        log.lock().unwrap().clone()
    }

    fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
        headers.get(name).and_then(|value| value.to_str().ok())
    }

    /// How many values one header carries.
    fn values(headers: &HeaderMap, name: &str) -> usize {
        headers.get_all(name).iter().count()
    }

    /// Runs a fake MCP server on a loopback port.
    async fn server(log: Log, answer: Answer) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/",
            post(move |headers: HeaderMap, body: Bytes| {
                let log = log.clone();
                let answer = answer.clone();
                async move {
                    let message: Value = serde_json::from_slice(&body).unwrap();
                    log.lock().unwrap().push(Received {
                        message: message.clone(),
                        headers: headers.clone(),
                    });
                    answer(&message, &headers)
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        (format!("http://{address}"), task)
    }

    fn json_response(body: impl Into<String>) -> Response {
        Response::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.into()))
            .unwrap()
    }

    fn rpc_result(id: &Value, result: Value) -> Response {
        json_response(json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
    }

    fn rpc_error(id: &Value, message: &str) -> Response {
        json_response(
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": message}})
                .to_string(),
        )
    }

    fn empty(status: StatusCode) -> Response {
        Response::builder()
            .status(status)
            .body(Body::empty())
            .unwrap()
    }

    fn event_stream(body: String) -> Response {
        Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(body))
            .unwrap()
    }

    fn sse(messages: &[Value]) -> String {
        messages
            .iter()
            .map(|message| format!("data: {message}\n\n"))
            .collect()
    }

    fn initialize(id: &Value) -> Response {
        Response::builder()
            .header(CONTENT_TYPE, "application/json")
            .header("mcp-session-id", SESSION)
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": PROTOCOL_VERSION,
                        "capabilities": {},
                        "serverInfo": {"name": "fake", "version": "1.0.0"},
                    },
                })
                .to_string(),
            ))
            .unwrap()
    }

    /// The handshake answers, when the message belongs to the handshake.
    fn handshake(message: &Value) -> Option<Response> {
        match message.get("method").and_then(Value::as_str)? {
            "initialize" => Some(initialize(&message["id"])),
            "notifications/initialized" => Some(empty(StatusCode::ACCEPTED)),
            _ => None,
        }
    }

    #[tokio::test]
    async fn performs_the_handshake_and_echoes_the_session() {
        let log = log();
        let (url, task) = server(
            log.clone(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                handshake(message).expect("only the handshake messages arrive")
            }),
        )
        .await;
        let mut client = McpClient::new(&url, Some("secret-token")).unwrap();

        client.open().await.unwrap();

        let requests = received(&log);
        assert_eq!(
            requests.len(),
            2,
            "initialize and the initialized notification"
        );
        let initialize = &requests[0];
        assert_eq!(initialize.message["jsonrpc"], "2.0");
        assert_eq!(initialize.message["method"], "initialize");
        assert_eq!(initialize.message["id"], 1);
        assert_eq!(
            initialize.message["params"]["protocolVersion"],
            PROTOCOL_VERSION
        );
        assert_eq!(
            initialize.message["params"]["capabilities"],
            json!({
                "extensions": {
                    "io.modelcontextprotocol/ui": {
                        "mimeTypes": ["text/html;profile=mcp-app"],
                    },
                },
            }),
            "the handshake names the UI extension this host renders"
        );
        assert_eq!(initialize.message["params"]["clientInfo"]["name"], "neha");
        assert_eq!(
            initialize.message["params"]["clientInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(
            header(&initialize.headers, "content-type"),
            Some("application/json")
        );
        assert_eq!(
            header(&initialize.headers, "accept"),
            Some("application/json, text/event-stream")
        );
        assert_eq!(
            header(&initialize.headers, "authorization"),
            Some("Bearer secret-token")
        );
        assert_eq!(header(&initialize.headers, "mcp-session-id"), None);
        assert_eq!(header(&initialize.headers, "mcp-protocol-version"), None);

        let notification = &requests[1];
        assert_eq!(notification.message["jsonrpc"], "2.0");
        assert_eq!(notification.message["method"], "notifications/initialized");
        assert!(
            notification.message.get("id").is_none(),
            "a notification carries no id"
        );
        assert_eq!(
            header(&notification.headers, "mcp-session-id"),
            Some(SESSION)
        );
        assert_eq!(
            header(&notification.headers, "mcp-protocol-version"),
            Some(PROTOCOL_VERSION)
        );
        assert_eq!(
            header(&notification.headers, "authorization"),
            Some("Bearer secret-token")
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_configured_header_never_replaces_or_duplicates_the_clients_own() {
        let log = log();
        let (url, task) = server(
            log.clone(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                handshake(message).expect("only the handshake messages arrive")
            }),
        )
        .await;
        let configured: std::collections::BTreeMap<String, String> = [
            ("Authorization", "Bearer planted"),
            ("Proxy-Authorization", "Basic planted"),
            ("Cookie", "session=planted"),
            ("X-Api-Key", "planted"),
            ("Content-Type", "text/plain"),
            ("Accept", "*/*"),
            ("Mcp-Session-Id", "planted"),
            ("MCP-Protocol-Version", "1999-01-01"),
            ("X-Tenant", "acme"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
        let mut client = McpClient::new(&url, Some("secret-token"))
            .unwrap()
            .with_headers(&configured);

        client.open().await.unwrap();

        let requests = received(&log);
        let initialize = &requests[0];
        assert_eq!(
            header(&initialize.headers, "authorization"),
            Some("Bearer secret-token"),
            "the credential is the client's"
        );
        assert_eq!(
            header(&initialize.headers, "proxy-authorization"),
            None,
            "a proxy credential is never a package header"
        );
        assert_eq!(
            header(&initialize.headers, "cookie"),
            None,
            "a cookie is a credential, so it is never a package header"
        );
        assert_eq!(
            header(&initialize.headers, "x-api-key"),
            None,
            "a header whose name says key is a credential"
        );
        assert_eq!(
            header(&initialize.headers, "content-type"),
            Some("application/json")
        );
        assert_eq!(
            header(&initialize.headers, "accept"),
            Some("application/json, text/event-stream")
        );
        assert_eq!(
            header(&initialize.headers, "mcp-session-id"),
            None,
            "the client sets no session before it has one"
        );
        assert_eq!(
            header(&initialize.headers, "mcp-protocol-version"),
            None,
            "the protocol is named only once negotiated"
        );
        assert_eq!(
            header(&initialize.headers, "x-tenant"),
            Some("acme"),
            "a header the client does not own still reaches the server"
        );
        for name in ["authorization", "content-type", "accept", "x-tenant"] {
            assert_eq!(values(&initialize.headers, name), 1, "{name}");
        }
        assert_eq!(
            values(&initialize.headers, "proxy-authorization"),
            0,
            "a proxy credential never reaches the server"
        );

        let notification = &requests[1];
        assert_eq!(
            header(&notification.headers, "mcp-session-id"),
            Some(SESSION),
            "the session the server named replaces the configured one"
        );
        assert_eq!(
            header(&notification.headers, "mcp-protocol-version"),
            Some(PROTOCOL_VERSION),
            "the negotiated protocol replaces the configured one"
        );
        assert_eq!(values(&notification.headers, "mcp-session-id"), 1);
        assert_eq!(values(&notification.headers, "mcp-protocol-version"), 1);
        task.abort();
    }

    #[tokio::test]
    async fn lists_tools_across_pages() {
        let log = log();
        let (url, task) = server(
            log.clone(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                match message["params"].get("cursor").and_then(Value::as_str) {
                    None => rpc_result(
                        &message["id"],
                        json!({
                            "tools": [{
                                "name": "search",
                                "description": "Search the web.",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"query": {"type": "string"}},
                                },
                            }],
                            "nextCursor": "page-2",
                        }),
                    ),
                    Some("page-2") => {
                        rpc_result(&message["id"], json!({"tools": [{"name": "fetch"}]}))
                    }
                    Some(other) => panic!("the client sent an unexpected cursor: {other}"),
                }
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let tools = client.tools().await.unwrap();

        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "search");
        assert_eq!(tools[0].description, "Search the web.");
        assert_eq!(tools[0].input_schema["type"], "object");
        assert_eq!(
            tools[0].input_schema["properties"]["query"]["type"],
            "string"
        );
        assert_eq!(tools[1].name, "fetch");
        assert_eq!(tools[1].description, "", "a missing description is empty");
        assert_eq!(
            tools[1].input_schema,
            json!({}),
            "a missing schema is empty"
        );

        let requests = received(&log);
        assert_eq!(requests.len(), 4, "the handshake and two pages");
        assert_eq!(requests[2].message["method"], "tools/list");
        assert_eq!(requests[2].message["id"], 2);
        assert_eq!(requests[2].message["params"], json!({}));
        assert_eq!(
            header(&requests[2].headers, "mcp-session-id"),
            Some(SESSION)
        );
        assert_eq!(
            header(&requests[2].headers, "mcp-protocol-version"),
            Some(PROTOCOL_VERSION)
        );
        assert_eq!(requests[3].message["method"], "tools/list");
        assert_eq!(requests[3].message["id"], 3);
        assert_eq!(requests[3].message["params"], json!({"cursor": "page-2"}));
        task.abort();
    }

    #[tokio::test]
    async fn a_repeated_page_cursor_is_a_protocol_error() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                rpc_result(&message["id"], json!({"tools": [], "nextCursor": "again"}))
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let error = client.tools().await.unwrap_err();

        assert!(
            matches!(error, McpError::Protocol(ref message) if message == "the MCP server repeated a page cursor"),
            "{error}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn calls_a_tool_and_decodes_its_content() {
        let log = log();
        let padded = STANDARD.encode(b"pixel-bytes");
        let unpadded = STANDARD.encode(b"other-bytes");
        let unpadded = unpadded.trim_end_matches('=').to_owned();
        let (url, task) = server(
            log.clone(),
            Arc::new(move |message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                match message["params"]["name"].as_str() {
                    Some("render") => rpc_result(
                        &message["id"],
                        json!({
                            "content": [
                                {"type": "text", "text": "hello"},
                                {"type": "image", "data": padded, "mimeType": "image/png"},
                                {"type": "image", "data": unpadded, "mimeType": "image/jpeg"},
                                {
                                    "type": "resource",
                                    "resource": {
                                        "uri": "file:///report.txt",
                                        "mimeType": "text/plain",
                                        "text": "report body",
                                    },
                                },
                            ],
                        }),
                    ),
                    Some("broken") => rpc_result(
                        &message["id"],
                        json!({
                            "content": [{
                                "type": "image",
                                "data": "not-base64!",
                                "mimeType": "image/png",
                            }],
                        }),
                    ),
                    other => panic!("the client called an unexpected tool: {other:?}"),
                }
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let answer = client.call("render", &json!({"count": 3})).await.unwrap();

        assert!(!answer.is_error);
        assert_eq!(
            answer.content,
            vec![
                McpContent::Text("hello".to_owned()),
                McpContent::Image {
                    media_type: "image/png".to_owned(),
                    data: b"pixel-bytes".to_vec(),
                },
                McpContent::Image {
                    media_type: "image/jpeg".to_owned(),
                    data: b"other-bytes".to_vec(),
                },
                McpContent::Resource {
                    uri: "file:///report.txt".to_owned(),
                    mime_type: Some("text/plain".to_owned()),
                    text: Some("report body".to_owned()),
                    blob: None,
                    raw: json!({
                        "type": "resource",
                        "resource": {
                            "uri": "file:///report.txt",
                            "mimeType": "text/plain",
                            "text": "report body",
                        },
                    }),
                },
            ]
        );

        let requests = received(&log);
        let call = requests.last().unwrap();
        assert_eq!(call.message["method"], "tools/call");
        assert_eq!(
            call.message["params"],
            json!({"name": "render", "arguments": {"count": 3}})
        );

        let error = client.call("broken", &json!({})).await.unwrap_err();
        assert!(
            matches!(error, McpError::Protocol(ref message) if message == "the MCP server's image is not base64"),
            "{error}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_tool_error_is_an_answer() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                rpc_result(
                    &message["id"],
                    json!({
                        "content": [{"type": "text", "text": "the file is missing"}],
                        "isError": true,
                    }),
                )
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let answer = client.call("read", &json!({})).await.unwrap();

        assert!(answer.is_error);
        assert_eq!(
            answer.content,
            vec![McpContent::Text("the file is missing".to_owned())]
        );
        task.abort();
    }

    #[tokio::test]
    async fn reads_the_answer_from_an_event_stream() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                let progress = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {"progress": 1},
                });
                let other = json!({"jsonrpc": "2.0", "id": 4096, "result": {"tools": []}});
                let answer = json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": {"tools": [{
                        "name": "ping",
                        "description": "Ping.",
                        "inputSchema": {"type": "object"},
                    }]},
                });
                event_stream(sse(&[progress, other, answer]))
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let tools = client.tools().await.unwrap();

        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "ping");
        task.abort();
    }

    #[tokio::test]
    async fn reads_the_matching_answer_from_a_batch() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                let progress = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {"progress": 1},
                });
                let answer = json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": {"tools": [{
                        "name": "batch",
                        "description": "From a batch.",
                        "inputSchema": {"type": "object"},
                    }]},
                });
                json_response(json!([progress, answer]).to_string())
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let tools = client.tools().await.unwrap();

        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "batch");
        task.abort();
    }

    #[tokio::test]
    async fn an_event_stream_without_the_answer_is_a_protocol_error() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                event_stream(sse(&[json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {"progress": 1},
                })]))
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let error = client.tools().await.unwrap_err();

        assert!(matches!(error, McpError::Protocol(_)), "{error}");
        task.abort();
    }

    #[tokio::test]
    async fn a_malformed_answer_is_a_protocol_error() {
        let (url, task) = server(
            log(),
            Arc::new(|_: &Value, _: &HeaderMap| json_response("not json")),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();

        let error = client.open().await.unwrap_err();

        assert!(matches!(error, McpError::Protocol(_)), "{error}");
        task.abort();
    }

    #[tokio::test]
    async fn unauthorized_or_forbidden_is_not_connected() {
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let (url, task) = server(
                log(),
                Arc::new(move |_: &Value, _: &HeaderMap| empty(status)),
            )
            .await;
            let mut client = McpClient::new(&url, None).unwrap();

            let error = client.open().await.unwrap_err();

            assert!(
                matches!(error, McpError::NotConnected { status: code } if code == status.as_u16()),
                "{error}"
            );
            task.abort();
        }
    }

    #[tokio::test]
    async fn a_server_failure_is_a_protocol_error() {
        let (url, task) = server(
            log(),
            Arc::new(|_: &Value, _: &HeaderMap| empty(StatusCode::INTERNAL_SERVER_ERROR)),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();

        let error = client.open().await.unwrap_err();

        assert!(matches!(error, McpError::Protocol(_)), "{error}");
        task.abort();
    }

    #[tokio::test]
    async fn a_json_rpc_error_is_a_protocol_error_without_the_credential() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                rpc_error(&message["id"], "the token secret-token is not accepted")
            }),
        )
        .await;
        let mut client = McpClient::new(&url, Some("secret-token")).unwrap();

        let error = client.open().await.unwrap_err();

        assert!(matches!(error, McpError::Protocol(_)), "{error}");
        assert!(
            !error.to_string().contains("secret-token"),
            "an error never carries the credential: {error}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn an_unreachable_server_is_unreachable() {
        // A port this test opened and closed has no listener for the client.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let mut client = McpClient::new(&format!("http://{address}"), None).unwrap();

        let error = client.open().await.unwrap_err();

        assert!(matches!(error, McpError::Unreachable(_)), "{error}");
    }

    #[tokio::test]
    async fn new_rejects_a_url_that_is_not_https_or_loopback_http() {
        assert!(matches!(
            McpClient::new("", None),
            Err(McpError::Protocol(_))
        ));
        assert!(matches!(
            McpClient::new("not a url", None),
            Err(McpError::Protocol(_))
        ));
        assert!(matches!(
            McpClient::new("http://example.com/mcp", None),
            Err(McpError::Protocol(_))
        ));
        assert!(matches!(
            McpClient::new("ftp://127.0.0.1/mcp", None),
            Err(McpError::Protocol(_))
        ));
        assert!(McpClient::new("https://example.com/mcp", None).is_ok());
        assert!(McpClient::new("http://127.0.0.1:8080/mcp", None).is_ok());
        assert!(McpClient::new("http://localhost:8080/mcp", None).is_ok());
        assert!(McpClient::new("http://[::1]:8080/mcp", None).is_ok());
    }

    #[tokio::test]
    async fn an_answer_larger_than_the_limit_is_a_protocol_error() {
        let padding = "a".repeat(MAX_ANSWER_BYTES);
        let (url, task) = server(
            log(),
            Arc::new(move |message: &Value, _: &HeaderMap| {
                rpc_result(&message["id"], json!({"padding": padding}))
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();

        let error = client.open().await.unwrap_err();

        assert!(
            matches!(error, McpError::Protocol(ref message) if message == "the server's answer is too large"),
            "{error}"
        );
        task.abort();
    }
    #[tokio::test]
    async fn a_handshake_version_this_client_does_not_speak_is_refused() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                match message.get("method").and_then(Value::as_str) {
                    Some("initialize") => json_response(
                        json!({
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "result": {
                                "protocolVersion": "2024-11-05",
                                "capabilities": {},
                                "serverInfo": {"name": "fake", "version": "1.0.0"},
                            },
                        })
                        .to_string(),
                    ),
                    _ => empty(StatusCode::ACCEPTED),
                }
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();

        let error = client.open().await.unwrap_err();
        assert!(matches!(error, McpError::Protocol(_)), "{error}");
        task.abort();
    }

    #[tokio::test]
    async fn an_event_stream_may_end_events_with_carriage_returns() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                assert_eq!(message["method"], "tools/list");
                let answer = json!({
                    "jsonrpc": "2.0",
                    "id": message["id"],
                    "result": {"tools": [{ "name": "search", "inputSchema": {} }]},
                });
                // A CR-only stream may carry other fields before the data.
                event_stream(format!("event: message\rdata: {answer}\r\r"))
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let tools = client.tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "search");
        task.abort();
    }

    #[tokio::test]
    async fn the_sixteenth_page_may_be_the_last() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                assert_eq!(message["method"], "tools/list");
                let cursor = message["params"]["cursor"].as_str();
                let page: u32 = cursor
                    .and_then(|cursor| cursor.strip_prefix("page-"))
                    .and_then(|page| page.parse().ok())
                    .unwrap_or(1);
                let mut result = json!({
                    "tools": [{
                        "name": format!("tool-{page}"),
                        "inputSchema": {"type": "object"},
                    }],
                });
                if page < 16 {
                    result["nextCursor"] = json!(format!("page-{}", page + 1));
                }
                rpc_result(&message["id"], result)
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let tools = client.tools().await.unwrap();
        assert_eq!(tools.len(), 16);
        assert_eq!(tools[15].name, "tool-16");
        task.abort();
    }

    #[tokio::test]
    async fn a_tool_declaration_names_the_app_that_renders_it() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                assert_eq!(message["method"], "tools/list");
                rpc_result(
                    &message["id"],
                    json!({
                        "tools": [
                            {
                                "name": "chart",
                                "description": "Plot a chart.",
                                "inputSchema": {"type": "object"},
                                "_meta": {"ui": {"resourceUri": "ui://charts/bar"}},
                            },
                            {
                                "name": "flat",
                                "inputSchema": {},
                                "_meta": {"ui/resourceUri": "ui://charts/flat"},
                            },
                            {
                                "name": "hidden",
                                "inputSchema": {},
                                "_meta": {"ui": {
                                    "visibility": ["app"],
                                    "resourceUri": "ui://charts/hidden",
                                }},
                            },
                            {
                                "name": "both",
                                "inputSchema": {},
                                "_meta": {"ui": {"visibility": ["model", "app"]}},
                            },
                            {
                                "name": "elsewhere",
                                "inputSchema": {},
                                "_meta": {"ui": {"resourceUri": "file:///etc/passwd"}},
                            },
                        ],
                    }),
                )
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let tools = client.tools().await.unwrap();

        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["chart", "flat", "both", "elsewhere"],
            "a tool only an app sees is not offered to the model"
        );
        assert_eq!(tools[0].ui_resource.as_deref(), Some("ui://charts/bar"));
        assert_eq!(
            tools[1].ui_resource.as_deref(),
            Some("ui://charts/flat"),
            "the deprecated flat key still names the app"
        );
        assert_eq!(tools[2].ui_resource, None);
        assert_eq!(
            tools[3].ui_resource, None,
            "a resource of another scheme is no app this host renders"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_resource_is_read_by_its_uri() {
        let (url, log) = {
            let log = log();
            let (url, task) = server(
                log.clone(),
                Arc::new(|message: &Value, _: &HeaderMap| {
                    if let Some(response) = handshake(message) {
                        return response;
                    }
                    assert_eq!(message["method"], "resources/read");
                    rpc_result(
                        &message["id"],
                        json!({
                            "contents": [
                                {"uri": "ui://other/view", "text": "not this one"},
                                {
                                    "uri": "ui://charts/bar",
                                    "mimeType": APP_MIME_TYPE,
                                    "text": "<html></html>",
                                    "_meta": {"ui": {"csp": {
                                        "connectDomains": ["https://api.example.com"],
                                        "resourceDomains": ["https://cdn.example.com"],
                                        "frameDomains": ["https://frames.example.com"],
                                        "baseUriDomains": ["https://base.example.com"],
                                    }}},
                                },
                            ],
                        }),
                    )
                }),
            )
            .await;
            (url, (log, task))
        };
        let (log, task) = log;
        let mut client = McpClient::new(&url, Some("secret-token")).unwrap();
        client.open().await.unwrap();

        let resource = client.read_resource("ui://charts/bar").await.unwrap();

        assert_eq!(resource.uri, "ui://charts/bar");
        assert_eq!(resource.mime_type.as_deref(), Some(APP_MIME_TYPE));
        assert_eq!(resource.data, b"<html></html>");
        assert_eq!(
            resource.csp,
            Some(UiCsp {
                connect_domains: vec!["https://api.example.com".to_owned()],
                resource_domains: vec!["https://cdn.example.com".to_owned()],
                frame_domains: vec!["https://frames.example.com".to_owned()],
                base_uri_domains: vec!["https://base.example.com".to_owned()],
            })
        );
        let read = received(&log);
        let request = read.last().unwrap();
        assert_eq!(request.message["method"], "resources/read");
        assert_eq!(request.message["params"], json!({"uri": "ui://charts/bar"}));
        assert_eq!(
            header(&request.headers, "mcp-session-id"),
            Some(SESSION),
            "the read uses the session the handshake settled"
        );
        assert_eq!(
            header(&request.headers, "authorization"),
            Some("Bearer secret-token"),
            "the read uses the credential the call uses"
        );
        task.abort();
    }

    #[tokio::test]
    async fn a_blob_resource_is_decoded() {
        let encoded = STANDARD.encode(b"report bytes");
        let (url, task) = server(
            log(),
            Arc::new(move |message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                rpc_result(
                    &message["id"],
                    json!({"contents": [{
                        "uri": "ui://charts/blob",
                        "mimeType": APP_MIME_TYPE,
                        "blob": encoded,
                    }]}),
                )
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let resource = client.read_resource("ui://charts/blob").await.unwrap();

        assert_eq!(resource.data, b"report bytes");
        assert_eq!(resource.mime_type.as_deref(), Some(APP_MIME_TYPE));
        task.abort();
    }

    #[tokio::test]
    async fn a_resource_read_reports_its_media_type() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                rpc_result(
                    &message["id"],
                    json!({"contents": [{
                        "uri": "ui://charts/bar",
                        "mimeType": "text/html",
                        "text": "<html></html>",
                    }]}),
                )
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        // The client reports what the server answered; the Space decides
        // whether that type is an app it renders.
        let resource = client.read_resource("ui://charts/bar").await.unwrap();

        assert_eq!(resource.mime_type.as_deref(), Some("text/html"));
        task.abort();
    }

    #[tokio::test]
    async fn a_resource_read_answers_only_the_uri_it_was_asked_for() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                rpc_result(
                    &message["id"],
                    json!({"contents": [{"uri": "ui://other/view", "text": "no"}]}),
                )
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let error = client.read_resource("ui://charts/bar").await.unwrap_err();
        assert!(
            matches!(error, McpError::Protocol(ref message) if message == "the MCP server answered no resource it was asked for"),
            "{error}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn an_unknown_resource_metadata_is_no_policy() {
        let (url, task) = server(
            log(),
            Arc::new(|message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                rpc_result(
                    &message["id"],
                    json!({"contents": [{
                        "uri": "ui://charts/bar",
                        "mimeType": APP_MIME_TYPE,
                        "text": "<html></html>",
                        "_meta": "not a metadata document",
                    }]}),
                )
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let resource = client.read_resource("ui://charts/bar").await.unwrap();

        assert_eq!(resource.csp, None, "an unknown shape declares nothing");
        assert_eq!(resource.content_security_policy(None), DEFAULT_APP_CSP);
        task.abort();
    }

    #[tokio::test]
    async fn a_resource_larger_than_the_limit_is_refused() {
        let padding = "a".repeat(MAX_ANSWER_BYTES);
        let (url, task) = server(
            log(),
            Arc::new(move |message: &Value, _: &HeaderMap| {
                if let Some(response) = handshake(message) {
                    return response;
                }
                rpc_result(
                    &message["id"],
                    json!({"contents": [{"uri": "ui://charts/bar", "text": padding}]}),
                )
            }),
        )
        .await;
        let mut client = McpClient::new(&url, None).unwrap();
        client.open().await.unwrap();

        let error = client.read_resource("ui://charts/bar").await.unwrap_err();
        assert!(
            matches!(error, McpError::Protocol(ref message) if message == "the server's answer is too large"),
            "{error}"
        );
        task.abort();
    }

    #[test]
    fn a_server_request_does_not_answer_the_client() {
        let request = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
        assert!(super::matching_message(request, 1).is_none());
        let answer = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {}});
        assert!(super::matching_message(answer, 1).is_some());
    }

    #[test]
    fn one_call_carries_one_traceparent_in_header_and_meta() {
        use opentelemetry::trace::TracerProvider as _;
        use tracing_subscriber::layer::SubscriberExt as _;

        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder().build();
        let tracer = provider.tracer("mcp-test");
        let subscriber =
            tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));
        let _guard = tracing::subscriber::set_default(subscriber);

        let client = McpClient::new("http://127.0.0.1:1", Some("secret-token")).unwrap();
        let span = tracing::info_span!("mcp.call");
        span.in_scope(|| {
            // The header and the JSON-RPC field are built from the same
            // current span, so a server sees one parent context.
            let headers = client.request_headers();
            let mut params = json!({});
            crate::diagnostics::inject_json_meta(&mut params);
            let header = header(&headers, "traceparent").expect("a traceparent header");
            let meta = params["_meta"]["traceparent"]
                .as_str()
                .expect("a traceparent in _meta");
            assert_eq!(header, meta, "one call has one parent context");
            assert!(header.starts_with("00-") && header.len() == 55);
        });
    }
}
