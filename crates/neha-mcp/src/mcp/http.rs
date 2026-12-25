//! The Model Context Protocol client for the Streamable HTTP transport.
//!
//! A server is reached at one HTTPS URL, or HTTP on a loopback address. Each
//! JSON-RPC message is one POST; an answer is a JSON document or the first
//! matching event in an event stream. The `initialize` answer names the session
//! later requests carry, and the protocol revision header starts only after
//! that handshake. One client shares a connection pool and request-id sequence.
//!
//! The request timeout covers the whole exchange, including reading an event
//! stream. A failed exchange is returned once, except an expired HTTP session:
//! a request carrying a session id that the server answers 404 is re-handshaken
//! and retried once. The parent module owns the protocol types, pagination,
//! and answer decoding.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tracing::Instrument as _;
use zeroize::Zeroizing;

use crate::net::{apply_outbound_policy, endpoint_is_allowed, find_policy_error, url_is_loopback};

use super::{
    MAX_ANSWER_BYTES, McpAnswer, McpError, McpResource, McpTool, PROTOCOL_VERSION, ToolPages,
    answer_from_json, header_class, malformed, protocol_error, resource_from_answer,
};

/// The header a server names the session it made for the client.
const SESSION_ID_HEADER: &str = "Mcp-Session-Id";

/// The header a client names the protocol revision it speaks.
const PROTOCOL_VERSION_HEADER: &str = "MCP-Protocol-Version";

/// How long one request may wait for its answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The most icons an `initialize` answer may name.
const MAX_SERVER_INFO_ICONS: usize = 16;

/// The `serverInfo` an MCP server states in its `initialize` answer.
///
/// The handshake names who speaks: its programmatic name, optional display
/// text, version, website, and icons. Every field is the server's own claim
/// and stays as it stated it; a caller that shows or fetches one checks it
/// first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerInfo {
    /// The server's programmatic name.
    pub name: String,
    /// The human-readable title the server gives itself, when it gives one.
    pub title: Option<String>,
    /// The server's version, when it states one.
    pub version: Option<String>,
    /// What the server says it is, when it says.
    pub description: Option<String>,
    /// The server's website, when it names one.
    pub website_url: Option<String>,
    /// The icons the server names for itself.
    pub icons: Vec<ServerIcon>,
}

/// One icon a server names in its `serverInfo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerIcon {
    /// The icon's source, as the server named it.
    pub src: String,
    /// The media type the server declares, when it declares one.
    pub mime_type: Option<String>,
}

/// What one `initialize` handshake says about the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenDetails {
    /// The server's self-description.
    pub server_info: ServerInfo,
    /// The protocol revision the handshake settled on.
    pub protocol_version: String,
    /// Whether the server declared the tools capability.
    pub tools_supported: bool,
}

/// One MCP server the Space may call.
///
/// [`McpClient::open`] performs the handshake, and [`McpClient::tools`] and
/// [`McpClient::call`] work only after it. A server that forgot the session is
/// re-handshaken transparently on the next request.
pub struct McpClient {
    /// The server's address: HTTPS anywhere, or HTTP on a loopback address.
    url: reqwest::Url,
    /// The bearer token the server requires, when the Space has one.
    credential: Option<Zeroizing<String>>,
    /// The connection pool every request of this client shares, reused across
    /// clients under the same deployment policy.
    http: Arc<reqwest::Client>,
    /// The next JSON-RPC request id.
    next_id: u64,
    /// The session the server named in its `initialize` answer.
    session_id: Option<String>,
    /// The protocol revision the handshake settled on, once it has.
    protocol_version: Option<&'static str>,
    /// Whether the server declared the tools capability.
    tools_supported: bool,
    /// Whether the handshake completed.
    opened: bool,
    /// The server's self-description, once the handshake read it.
    server_info: Option<ServerInfo>,
    /// How long one request may wait for its answer.
    timeout: Duration,
    /// Fixed headers a package configures for this server.
    headers: reqwest::header::HeaderMap,
    /// The scrubber covering the bearer token, server URL, and configured
    /// headers, built at most once on first redaction.
    scrubber: OnceLock<crate::redact::SecretSet>,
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
    pub fn new(
        url: &str,
        credential: Option<&str>,
        security: crate::SecurityPolicy,
    ) -> Result<Self, McpError> {
        let (url, credential) = validate_endpoint(url, credential, &security)?;
        let http = shared_http_client(&security)?;

        Ok(Self::assemble(url, credential, http))
    }

    /// Builds a client for one server address around an existing HTTP pool.
    ///
    /// The pool must keep the MCP transport's rules: no redirects, and only
    /// addresses the deployment's outbound policy admits. Sharing one pool
    /// across calls lets their TCP/TLS connections be reused.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the address is empty, invalid, or
    /// does not meet that rule.
    pub fn with_http_client(
        url: &str,
        credential: Option<&str>,
        security: crate::SecurityPolicy,
        http: Arc<reqwest::Client>,
    ) -> Result<Self, McpError> {
        let (url, credential) = validate_endpoint(url, credential, &security)?;

        Ok(Self::assemble(url, credential, http))
    }

    /// Assembles one client around a validated address and HTTP pool.
    fn assemble(url: reqwest::Url, credential: Option<String>, http: Arc<reqwest::Client>) -> Self {
        Self {
            url,
            credential: credential.map(Zeroizing::new),
            http,
            next_id: 1,
            session_id: None,
            protocol_version: None,
            tools_supported: false,
            opened: false,
            server_info: None,
            timeout: REQUEST_TIMEOUT,
            headers: reqwest::header::HeaderMap::new(),
            scrubber: OnceLock::new(),
        }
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
        // The scrubber covers the configured headers and is built lazily on
        // the first redaction; drop any earlier build so it sees these.
        self.scrubber = OnceLock::new();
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
        if let Some(version) = self.protocol_version {
            headers.insert(PROTOCOL_VERSION_HEADER, HeaderValue::from_static(version));
        }
        if let Some(session) = &self.session_id
            && let Ok(value) = HeaderValue::from_str(session)
        {
            headers.insert(SESSION_ID_HEADER, value);
        }
        if let Some(credential) = &self.credential
            && let Ok(value) = HeaderValue::from_str(&format!("Bearer {}", credential.as_str()))
        {
            headers.insert(AUTHORIZATION, value);
        }
        crate::telemetry::inject_headers(&mut headers);
        headers
    }

    /// Returns the outbound headers built for one request, for traceparent tests.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn request_headers_for_test(&self) -> HeaderMap {
        self.request_headers()
    }

    /// Returns the HTTP pool one client uses, for connection-reuse tests.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn http_client_for_test(&self) -> &Arc<reqwest::Client> {
        &self.http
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
        self.open_details().await.map(|_| ())
    }

    /// Performs the `initialize` handshake and returns what it said about the
    /// server and protocol.
    ///
    /// Like [`McpClient::open`], call it once before
    /// [`McpClient::tools`] or [`McpClient::call`]; an already open client
    /// answers with the handshake it already read.
    ///
    /// # Errors
    ///
    /// Returns the same failures [`McpClient::open`] reports.
    pub async fn open_details(&mut self) -> Result<OpenDetails, McpError> {
        if self.opened {
            return Ok(OpenDetails {
                server_info: self.server_info.clone().unwrap_or_default(),
                protocol_version: self.protocol_version.unwrap_or(PROTOCOL_VERSION).to_owned(),
                tools_supported: self.tools_supported,
            });
        }
        // The extension tells a server this host renders an app's HTML; a
        // server that offers none still answers the handshake.
        let params = super::initialize_params(env!("CARGO_PKG_VERSION"));
        let answer = self.rpc("initialize", Some(params)).await?;
        let negotiated = answer
            .result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol_error(super::VERSION_MISSING))?;
        let protocol_version = super::supported_protocol_version(negotiated)
            .ok_or_else(|| protocol_error(super::VERSION_MISMATCH))?;
        let server_info = server_info_from(&answer.result);
        self.session_id = answer.session_id;
        self.protocol_version = Some(protocol_version);
        self.tools_supported = answer
            .result
            .get("capabilities")
            .and_then(Value::as_object)
            .is_some_and(|capabilities| capabilities.get("tools").is_some());
        if let Err(error) = self.notify("notifications/initialized").await {
            self.reset_session();
            return Err(error);
        }
        self.opened = true;
        self.server_info = Some(server_info.clone());
        Ok(OpenDetails {
            server_info,
            protocol_version: protocol_version.to_owned(),
            tools_supported: self.tools_supported,
        })
    }

    /// The `serverInfo` the handshake read, once the client is open.
    #[must_use]
    pub fn server_info(&self) -> Option<&ServerInfo> {
        self.server_info.as_ref()
    }

    /// Whether the server declared the tools capability.
    ///
    /// A resources-only or prompts-only server is legal; a caller checking
    /// reachability must not send it a `tools/list` it never offered.
    #[must_use]
    pub const fn supports_tools(&self) -> bool {
        self.tools_supported
    }

    /// Lists every tool the server offers, following `nextCursor` pagination.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the client is not open or the
    /// server's answer does not fit the protocol, and the transport failures
    /// [`McpClient::open`] reports.
    pub async fn tools(&mut self) -> Result<Vec<McpTool>, McpError> {
        self.tools_with_truncation().await.map(|(tools, _)| tools)
    }

    /// Lists the server's public tools alongside whether pagination stopped
    /// early at the client's tool or page cap.
    ///
    /// # Errors
    ///
    /// Returns [`McpError::Protocol`] when the client is not open or the
    /// server's answer does not fit the protocol, and the transport failures
    /// [`McpClient::open`] reports.
    pub async fn tools_with_truncation(&mut self) -> Result<(Vec<McpTool>, bool), McpError> {
        self.require_open()?;
        let mut pages = ToolPages::new();
        loop {
            let answer = self.rpc("tools/list", Some(pages.params())).await?;
            if !pages.accept(&answer.result)? {
                return Ok(pages.into_parts());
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
    ///
    /// A server that answered HTTP 404 to a request carrying a session id has
    /// forgotten that session. The client clears what the old handshake
    /// negotiated, opens a fresh session, and retries the request once under
    /// the new id, so a cached session survives a server restart transparently.
    async fn rpc(&mut self, method: &str, params: Option<Value>) -> Result<Reply, McpError> {
        let started = std::time::Instant::now();
        let span = tracing::info_span!(
            target: "neha::mcp",
            "mcp.call",
            method,
            transport = "http",
            otel.kind = "client",
        );
        let mut outcome = self
            .rpc_attempt(method, params.as_ref(), &span, self.timeout)
            .await;
        if self.session_id.is_some()
            && method != "initialize"
            && matches!(&outcome, Err(ExchangeError::SessionExpired))
        {
            self.reset_session();
            let remaining = self.timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                outcome = Err(ExchangeError::failed(unreachable_error(
                    "the server did not answer in time",
                )));
            } else {
                // The handshake sends its own `initialize` through `rpc`, so box
                // this rare re-handshake to keep the async future sized and bound
                // it to the caller's remaining timeout budget.
                outcome = match tokio::time::timeout(remaining, Box::pin(self.open_details())).await
                {
                    Ok(Ok(_)) => {
                        let remaining = self.timeout.saturating_sub(started.elapsed());
                        if remaining.is_zero() {
                            Err(ExchangeError::failed(unreachable_error(
                                "the server did not answer in time",
                            )))
                        } else {
                            self.rpc_attempt(method, params.as_ref(), &span, remaining)
                                .await
                        }
                    }
                    Ok(Err(error)) => {
                        self.reset_session();
                        Err(ExchangeError::failed(error))
                    }
                    Err(_) => {
                        self.reset_session();
                        Err(ExchangeError::failed(unreachable_error(
                            "the server did not answer in time",
                        )))
                    }
                };
            }
        } else if let Err(ExchangeError::Failed {
            ref error,
            retry_after_unparsed,
        }) = outcome
            && !retry_after_unparsed
            && let Some(delay) = read_only_probe_retry_delay(method, error)
            && let Some(remaining) = self.timeout.checked_sub(started.elapsed())
            && remaining > delay
        {
            // Only read-only discovery probes (`initialize`, `tools/list`) get
            // a single short retry; `tools/call` and `resources/read` are never
            // retried automatically.
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let budget = self.timeout.saturating_sub(started.elapsed());
            if !budget.is_zero() {
                outcome = self
                    .rpc_attempt(method, params.as_ref(), &span, budget)
                    .await;
            }
        }
        let result = match outcome {
            Ok(reply) => Ok(reply),
            Err(ExchangeError::SessionExpired) => {
                Err(protocol_error("the MCP server answered with HTTP 404"))
            }
            Err(ExchangeError::Failed { error, .. }) => Err(error),
        };
        let label_outcome = if result.is_ok() { "ok" } else { "failed" };
        crate::telemetry::record_mcp_call(label_outcome);
        crate::telemetry::record_mcp_call_duration(
            bounded_mcp_method(method),
            label_outcome,
            started.elapsed().as_secs_f64(),
        );
        span.in_scope(|| match &result {
            Ok(_) => tracing::debug!(target: "neha::mcp", event = "mcp.call", outcome = "ok", "an MCP call answered"),
            Err(error) => tracing::warn!(target: "neha::mcp", event = "mcp.call", outcome = "failed", error_kind = mcp_error_kind(error), "an MCP call failed"),
        });
        result
    }

    /// Sends one JSON-RPC request once, numbering it for this attempt.
    async fn rpc_attempt(
        &mut self,
        method: &str,
        params: Option<&Value>,
        span: &tracing::Span,
        budget: Duration,
    ) -> Result<Reply, ExchangeError> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(params) = params {
            let mut params = params.clone();
            span.in_scope(|| crate::telemetry::inject_json_meta(&mut params));
            message["params"] = params;
        }
        match tokio::time::timeout(budget, self.exchange(&message, id))
            .instrument(span.clone())
            .await
        {
            Ok(result) => result,
            Err(_) => Err(ExchangeError::failed(unreachable_error(
                "the server did not answer in time",
            ))),
        }
    }

    /// Clears the handshake state so the next open starts a new session.
    fn reset_session(&mut self) {
        self.session_id = None;
        self.protocol_version = None;
        self.tools_supported = false;
        self.opened = false;
        self.server_info = None;
    }

    /// Sends one JSON-RPC notification and accepts any success status.
    async fn notify(&self, method: &str) -> Result<(), McpError> {
        let message = json!({"jsonrpc": "2.0", "method": method});
        match tokio::time::timeout(self.timeout, self.send(&message)).await {
            Ok(response) => {
                let response = response?;
                let (retry_after_secs, _) = parse_retry_after(&response);
                ensure_success(response.status().as_u16(), retry_after_secs)
            }
            Err(_) => Err(unreachable_error("the server did not answer in time")),
        }
    }

    /// Sends one JSON-RPC message.
    async fn send(&self, message: &Value) -> Result<reqwest::Response, McpError> {
        self.start(message).send().await.map_err(|error| {
            if find_policy_error(&error).is_some() {
                unreachable_error(
                    "the MCP server address is not allowed by the deployment's outbound policy",
                )
            } else {
                unreachable_error("the MCP server could not be reached")
            }
        })
    }

    /// Builds the POST for one JSON-RPC message.
    fn start(&self, message: &Value) -> reqwest::RequestBuilder {
        self.http
            .post(self.url.clone())
            .headers(self.request_headers())
            .json(message)
    }

    /// Sends one request and reads the answer to its id.
    async fn exchange(&self, message: &Value, id: u64) -> Result<Reply, ExchangeError> {
        let response = self.send(message).await.map_err(ExchangeError::failed)?;
        let status = response.status().as_u16();
        if status == 404 {
            return Err(ExchangeError::SessionExpired);
        }
        let (retry_after_secs, retry_after_unparsed) = parse_retry_after(&response);
        ensure_success(status, retry_after_secs).map_err(|error| ExchangeError::Failed {
            error,
            retry_after_unparsed,
        })?;
        // Read the headers before the body consumes the response.
        let session_id = header(&response, SESSION_ID_HEADER);
        let content_type = header(&response, CONTENT_TYPE);
        let result = self
            .read_answer(response, content_type.as_deref(), id)
            .await
            .map_err(ExchangeError::failed)?;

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

    /// Removes the credential, URL, and configured headers from text a server
    /// supplied.
    fn redact(&self, text: &str) -> String {
        let scrubber = self.scrubber.get_or_init(|| {
            build_http_scrubber(
                self.credential.as_ref().map(|token| token.as_str()),
                self.url.as_str(),
                &self.headers,
            )
        });
        let scrubbed = scrubber.scrub_text(text);
        if scrubber.contains_unredacted_in_text(&scrubbed) {
            crate::redact::REDACTED.to_owned()
        } else {
            scrubbed
        }
    }
}

/// Validates one server address under the deployment's outbound policy.
///
/// The address is HTTPS, or HTTP on a loopback address: a server on the
/// Space's own machine needs no certificate, and any other server is called
/// over HTTPS. Returns the parsed URL and the credential the client sends.
fn validate_endpoint(
    url: &str,
    credential: Option<&str>,
    security: &crate::SecurityPolicy,
) -> Result<(reqwest::Url, Option<String>), McpError> {
    let url = reqwest::Url::parse(url.trim())
        .map_err(|_| protocol_error("the MCP server URL is not valid"))?;
    let allowed = match url.scheme() {
        "https" => url.has_host(),
        "http" => url_is_loopback(&url),
        _ => false,
    };
    // reqwest connects IP literals without calling the DNS resolver.
    if !allowed
        || !endpoint_is_allowed(security, url.host_str().unwrap_or_default(), false)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(protocol_error(
            "the MCP server URL must be https://, or http:// on a loopback address, and carry no credentials or fragment",
        ));
    }
    let credential = credential
        .filter(|token| !token.is_empty())
        .map(str::to_owned);

    Ok((url, credential))
}

/// One MCP HTTP pool and the outbound policy it was built for.
type SharedClient = (crate::SecurityPolicy, Arc<reqwest::Client>);

/// Returns the process-shared MCP HTTP pool for one outbound policy.
///
/// One pool serves every MCP client under the same [`crate::SecurityPolicy`],
/// so consecutive tool calls reuse TCP/TLS connections. The client keeps the
/// MCP transport's rules: redirects are never followed, and DNS answers are
/// filtered by the deployment's egress policy.
pub(super) fn shared_http_client(
    security: &crate::SecurityPolicy,
) -> Result<Arc<reqwest::Client>, McpError> {
    static CLIENTS: OnceLock<Mutex<Vec<SharedClient>>> = OnceLock::new();
    let clients = CLIENTS.get_or_init(|| Mutex::new(Vec::new()));
    {
        let clients = clients.lock().unwrap_or_else(|error| error.into_inner());
        if let Some((_, client)) = clients.iter().find(|(policy, _)| policy == security) {
            return Ok(Arc::clone(client));
        }
    }
    let client = build_shared_http_client(security)?;
    let mut clients = clients.lock().unwrap_or_else(|error| error.into_inner());
    // Another thread may have built the pool while the lock was released.
    if let Some((_, existing)) = clients.iter().find(|(policy, _)| policy == security) {
        return Ok(Arc::clone(existing));
    }
    clients.push((security.clone(), Arc::clone(&client)));

    Ok(client)
}

/// Builds the HTTP pool one outbound policy shares.
fn build_shared_http_client(
    security: &crate::SecurityPolicy,
) -> Result<Arc<reqwest::Client>, McpError> {
    let builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        // A redirect could leave the address rule behind; a server answers
        // where it was connected.
        .redirect(reqwest::redirect::Policy::none());
    apply_outbound_policy(builder, security, false)
        .and_then(reqwest::ClientBuilder::build)
        .map(Arc::new)
        .map_err(|_| unreachable_error("the HTTP client could not be built"))
}

fn build_http_scrubber(
    credential: Option<&str>,
    url: &str,
    headers: &HeaderMap,
) -> crate::redact::SecretSet {
    let mut builder = crate::redact::SecretSet::builder();
    crate::redact::add_connection(
        &mut builder,
        credential,
        Some(url),
        headers.values().filter_map(|value| value.to_str().ok()),
    );
    builder.build()
}

/// Reads the `serverInfo` of one `initialize` answer.
///
/// The handshake is the server's own claim about itself; a field it does not
/// state, or states as something other than text, is left empty. A server
/// that names no `serverInfo` is still a legal server.
fn server_info_from(result: &Value) -> ServerInfo {
    let Some(info) = result.get("serverInfo").and_then(Value::as_object) else {
        return ServerInfo::default();
    };
    let text = |field: &str| {
        info.get(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let icons = info
        .get("icons")
        .and_then(Value::as_array)
        .map(|icons| {
            icons
                .iter()
                .filter_map(|icon| {
                    let object = icon.as_object()?;
                    let src = object.get("src")?.as_str()?.trim();
                    if src.is_empty() {
                        return None;
                    }
                    let mime_type = object
                        .get("mimeType")
                        .or_else(|| object.get("mime_type"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned);
                    Some(ServerIcon {
                        src: src.to_owned(),
                        mime_type,
                    })
                })
                .take(MAX_SERVER_INFO_ICONS)
                .collect()
        })
        .unwrap_or_default();

    ServerInfo {
        name: text("name").unwrap_or_default(),
        title: text("title"),
        version: text("version"),
        description: text("description"),
        website_url: text("websiteUrl").or_else(|| text("website_url")),
        icons,
    }
}

/// One exchange failure, keeping an expired HTTP session apart so a cached
/// session can be re-established transparently.
enum ExchangeError {
    /// The server answered HTTP 404: the session the request carried is gone.
    SessionExpired,
    /// Any other failure the caller reports.
    Failed {
        error: McpError,
        /// Whether a `Retry-After` header was present but not a whole number of
        /// seconds (for example an HTTP-date), in which case short automatic
        /// probe retries must be skipped.
        retry_after_unparsed: bool,
    },
}

impl ExchangeError {
    fn failed(error: McpError) -> Self {
        Self::Failed {
            error,
            retry_after_unparsed: false,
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

/// Maps an MCP JSON-RPC method name to a closed low-cardinality metric label.
fn bounded_mcp_method(method: &str) -> &'static str {
    match method {
        "initialize" => "initialize",
        "tools/list" => "tools/list",
        "tools/call" => "tools/call",
        "resources/read" => "resources/read",
        _ => "other",
    }
}

/// Returns the bounded backoff delay for a single retry of a read-only
/// discovery probe (`initialize` or `tools/list`), or `None` when the method
/// or error must not be retried automatically.
fn read_only_probe_retry_delay(method: &str, error: &McpError) -> Option<Duration> {
    if !matches!(method, "initialize" | "tools/list") {
        return None;
    }
    match error {
        McpError::RateLimited {
            retry_after_secs, ..
        } => match *retry_after_secs {
            Some(secs) if secs <= 2 => Some(Duration::from_secs(secs)),
            Some(_) => None,
            None => Some(Duration::from_millis(250)),
        },
        McpError::UpstreamUnavailable {
            status: 503,
            retry_after_secs,
            ..
        } => match *retry_after_secs {
            Some(secs) if secs <= 2 => Some(Duration::from_secs(secs)),
            Some(_) => None,
            None => Some(Duration::from_millis(250)),
        },
        McpError::UpstreamUnavailable {
            status: 502 | 504, ..
        } => Some(Duration::from_millis(250)),
        _ => None,
    }
}

/// Parses a numeric `Retry-After` header in whole seconds, distinguishing an
/// absent header (`(None, false)`) from a present non-numeric header such as an
/// RFC 9110 HTTP-date (`(None, true)`).
fn parse_retry_after(response: &reqwest::Response) -> (Option<u64>, bool) {
    let Some(raw) = response.headers().get(reqwest::header::RETRY_AFTER) else {
        return (None, false);
    };
    match raw
        .to_str()
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
    {
        Some(secs) => (Some(secs), false),
        None => (None, true),
    }
}

/// Names an MCP failure without its display text.
fn mcp_error_kind(error: &McpError) -> &'static str {
    match error {
        McpError::Unreachable(message) if message.contains("in time") => "timeout",
        McpError::Unreachable(_) => "unreachable",
        McpError::NotConnected { .. } => "auth_required",
        McpError::RateLimited { .. } => "rate_limited",
        McpError::UpstreamUnavailable { .. } => "upstream_5xx",
        McpError::Protocol(_) => "protocol",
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
fn ensure_success(status: u16, retry_after_secs: Option<u64>) -> Result<(), McpError> {
    if (200..300).contains(&status) {
        Ok(())
    } else if matches!(status, 401 | 403) {
        Err(McpError::NotConnected { status })
    } else if status == 429 {
        Err(McpError::RateLimited {
            retry_after_secs,
            message: "the MCP server rate-limited the request (HTTP 429)".to_owned(),
        })
    } else if (500..=599).contains(&status) {
        Err(McpError::UpstreamUnavailable {
            status,
            retry_after_secs: (status == 503).then_some(retry_after_secs).flatten(),
            message: format!("the MCP server answered with HTTP {status}"),
        })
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
mod tests;
