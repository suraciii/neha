//! Minimal protocol-level fake Streamable HTTP MCP server for tests.
//!
//! Handles JSON-RPC 2.0 handshake (`initialize`, `notifications/initialized`),
//! `tools/list`, `tools/call`, and `resources/read`, recording every incoming
//! message and HTTP header set while aborting its server task on drop. Keeps
//! zero Space OAuth or app-card orchestration.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::mcp::PROTOCOL_VERSION;

/// Default session identifier returned in fake MCP handshakes.
pub const DEFAULT_SESSION_ID: &str = "session-1";

/// Boxed future returned by async [`FakeMcpServer`] handlers.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// One JSON-RPC request observed by [`FakeMcpServer`].
#[derive(Clone, Debug)]
pub struct ReceivedRequest {
    /// Decoded JSON-RPC payload.
    pub message: Value,
    /// HTTP headers carried by the request.
    pub headers: HeaderMap,
}

impl ReceivedRequest {
    /// Returns the first UTF-8 value of one request header.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// Returns how many values one request header carried.
    #[must_use]
    pub fn header_count(&self, name: &str) -> usize {
        self.headers.get_all(name).iter().count()
    }
}

/// Builds a `200 OK` `application/json` response.
#[must_use]
pub fn json_response(body: impl Into<String>) -> Response {
    json_response_with_session(body, None)
}

/// Builds a `200 OK` `application/json` response with an optional `mcp-session-id`.
#[must_use]
pub fn json_response_with_session(body: impl Into<String>, session: Option<&str>) -> Response {
    let mut builder = Response::builder().header(CONTENT_TYPE, "application/json");
    if let Some(session) = session {
        builder = builder.header("mcp-session-id", session);
    }
    builder.body(Body::from(body.into())).unwrap()
}

/// Builds a JSON-RPC `result` response.
#[must_use]
pub fn rpc_result(id: &Value, result: Value) -> Response {
    rpc_result_with_session(id, result, None)
}

/// Builds a JSON-RPC `result` response with an optional `mcp-session-id`.
#[must_use]
pub fn rpc_result_with_session(id: &Value, result: Value, session: Option<&str>) -> Response {
    json_response_with_session(
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        session,
    )
}

/// Builds a JSON-RPC `error` response.
#[must_use]
pub fn rpc_error(id: &Value, code: i64, message: &str) -> Response {
    json_response(
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": code, "message": message},
        })
        .to_string(),
    )
}

/// Builds an empty HTTP response with `status`.
#[must_use]
pub fn empty_response(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .unwrap()
}

/// Builds a `200 OK` `text/event-stream` response.
#[must_use]
pub fn event_stream(body: impl Into<String>) -> Response {
    Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body.into()))
        .unwrap()
}

/// Encodes JSON-RPC messages as SSE `data:` frames.
#[must_use]
pub fn sse_messages(messages: &[Value]) -> String {
    messages
        .iter()
        .map(|message| format!("data: {message}\n\n"))
        .collect()
}

/// Builds a standard MCP `initialize` response.
#[must_use]
pub fn initialize_response(
    id: &Value,
    session: Option<&str>,
    protocol_version: &str,
    capabilities: Value,
    server_name: &str,
) -> Response {
    rpc_result_with_session(
        id,
        json!({
            "protocolVersion": protocol_version,
            "capabilities": capabilities,
            "serverInfo": {"name": server_name, "version": "1.0.0"},
        }),
        session,
    )
}

/// Answers standard MCP handshake messages (`initialize` and
/// `notifications/initialized`) using [`DEFAULT_SESSION_ID`].
#[must_use]
pub fn handshake_response(message: &Value) -> Option<Response> {
    match message.get("method").and_then(Value::as_str)? {
        "initialize" => Some(initialize_response(
            &message["id"],
            Some(DEFAULT_SESSION_ID),
            PROTOCOL_VERSION,
            json!({}),
            "fake",
        )),
        "notifications/initialized" => Some(empty_response(StatusCode::ACCEPTED)),
        _ => None,
    }
}

type RawAsyncHandler = Arc<dyn Fn(Value, HeaderMap) -> BoxFuture<Response> + Send + Sync>;
type ToolCallAsyncHandler = Arc<dyn Fn(Value) -> BoxFuture<Value> + Send + Sync>;
type ToolsListAsyncHandler = Arc<dyn Fn() -> BoxFuture<Vec<Value>> + Send + Sync>;
type ResourceReadHandler = Arc<dyn Fn(&Value) -> Value + Send + Sync>;

/// Builder for a declarative Streamable HTTP [`FakeMcpServer`].
pub struct FakeMcpServerBuilder {
    server_name: String,
    protocol_version: String,
    session_id: Option<String>,
    capabilities: Value,
    tools: Vec<Value>,
    delay: Option<Duration>,
    on_tools_list: Option<ToolsListAsyncHandler>,
    on_tool_call: Option<ToolCallAsyncHandler>,
    on_resource_read: Option<ResourceReadHandler>,
}

impl Default for FakeMcpServerBuilder {
    fn default() -> Self {
        Self {
            server_name: "fake".to_owned(),
            protocol_version: PROTOCOL_VERSION.to_owned(),
            session_id: Some(DEFAULT_SESSION_ID.to_owned()),
            capabilities: json!({"tools": {}}),
            tools: Vec::new(),
            delay: None,
            on_tools_list: None,
            on_tool_call: None,
            on_resource_read: None,
        }
    }
}

impl FakeMcpServerBuilder {
    /// Sets `serverInfo.name` in `initialize`.
    #[must_use]
    pub fn server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = name.into();
        self
    }

    /// Sets `protocolVersion` returned by `initialize`.
    #[must_use]
    pub fn protocol_version(mut self, version: impl Into<String>) -> Self {
        self.protocol_version = version.into();
        self
    }

    /// Sets (or disables with `None`) the `mcp-session-id` header returned on responses.
    #[must_use]
    pub fn session_id(mut self, session_id: Option<String>) -> Self {
        self.session_id = session_id;
        self
    }

    /// Sets `capabilities` returned by `initialize`.
    #[must_use]
    pub fn capabilities(mut self, capabilities: Value) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Replaces the tool definitions returned by `tools/list`.
    #[must_use]
    pub fn tools(mut self, tools: Vec<Value>) -> Self {
        self.tools = tools;
        self
    }

    /// Appends one tool definition with name and annotations.
    #[must_use]
    pub fn tool(mut self, name: impl Into<String>, annotations: Value) -> Self {
        self.tools.push(json!({
            "name": name.into(),
            "description": "A tool the test names.",
            "inputSchema": {"type": "object"},
            "annotations": annotations,
        }));
        self
    }

    /// Delays every response by `delay`.
    #[must_use]
    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    /// Overrides `tools/list` with an async handler (for gated discovery tests).
    #[must_use]
    pub fn on_tools_list_async<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Vec<Value>> + Send + 'static,
    {
        self.on_tools_list = Some(Arc::new(move || Box::pin(handler())));
        self
    }

    /// Sets a synchronous `tools/call` handler.
    ///
    /// Returning an object with a top-level `"error"` key answers with a
    /// JSON-RPC error object instead of `"result"`.
    #[must_use]
    pub fn on_tool_call(
        mut self,
        handler: impl Fn(&Value) -> Value + Send + Sync + 'static,
    ) -> Self {
        let handler = Arc::new(handler);
        self.on_tool_call = Some(Arc::new(move |message| {
            let handler = Arc::clone(&handler);
            Box::pin(async move { handler(&message) })
        }));
        self
    }

    /// Sets an async `tools/call` handler (for held/gated tool call tests).
    #[must_use]
    pub fn on_tool_call_async<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(Value) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Value> + Send + 'static,
    {
        self.on_tool_call = Some(Arc::new(move |message| Box::pin(handler(message))));
        self
    }

    /// Sets a synchronous `resources/read` handler.
    ///
    /// Returning an object with a top-level `"error"` key answers with a
    /// JSON-RPC error object instead of `"result"`.
    #[must_use]
    pub fn on_resource_read(
        mut self,
        handler: impl Fn(&Value) -> Value + Send + Sync + 'static,
    ) -> Self {
        self.on_resource_read = Some(Arc::new(handler));
        self
    }

    /// Binds an ephemeral loopback listener and spawns the fake MCP server.
    pub async fn start(self) -> FakeMcpServer {
        let config = Arc::new(self);
        FakeMcpServer::with_async_handler(move |message, _headers| {
            let config = Arc::clone(&config);
            async move {
                if let Some(delay) = config.delay {
                    tokio::time::sleep(delay).await;
                }
                let id = message.get("id").cloned().unwrap_or(Value::Null);
                let session = config.session_id.as_deref();
                match message["method"].as_str() {
                    Some("initialize") => initialize_response(
                        &id,
                        session,
                        &config.protocol_version,
                        config.capabilities.clone(),
                        &config.server_name,
                    ),
                    Some("notifications/initialized") => empty_response(StatusCode::ACCEPTED),
                    Some("tools/list") => {
                        let tools = match &config.on_tools_list {
                            Some(handler) => handler().await,
                            None => config.tools.clone(),
                        };
                        rpc_result_with_session(&id, json!({"tools": tools}), session)
                    }
                    Some("tools/call") => match &config.on_tool_call {
                        Some(handler) => {
                            let value = handler(message).await;
                            wrap_rpc_value(&id, value, session)
                        }
                        None => empty_response(StatusCode::ACCEPTED),
                    },
                    Some("resources/read") => {
                        let value = match &config.on_resource_read {
                            Some(handler) => handler(&message),
                            None => Value::Null,
                        };
                        wrap_rpc_value(&id, value, session)
                    }
                    _ => empty_response(StatusCode::ACCEPTED),
                }
            }
        })
        .await
    }
}

fn wrap_rpc_value(id: &Value, value: Value, session: Option<&str>) -> Response {
    let body = match value.get("error").cloned() {
        Some(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        None => json!({"jsonrpc": "2.0", "id": id, "result": value}),
    };
    json_response_with_session(body.to_string(), session)
}

/// Running fake Streamable HTTP MCP server; aborts its task on drop.
pub struct FakeMcpServer {
    url: String,
    requests: Arc<Mutex<Vec<ReceivedRequest>>>,
    messages: Arc<Mutex<Vec<Value>>>,
    headers: Arc<Mutex<Vec<HeaderMap>>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl FakeMcpServer {
    /// Starts a builder for declarative JSON-RPC MCP server behavior.
    #[must_use]
    pub fn builder() -> FakeMcpServerBuilder {
        FakeMcpServerBuilder::default()
    }

    /// Starts a fake MCP server driven by a synchronous raw JSON-RPC handler.
    pub async fn with_handler(
        handler: impl Fn(&Value, &HeaderMap) -> Response + Send + Sync + 'static,
    ) -> Self {
        let handler = Arc::new(handler);
        Self::with_async_handler(move |message, headers| {
            let handler = Arc::clone(&handler);
            async move { handler(&message, &headers) }
        })
        .await
    }

    /// Starts a fake MCP server driven by an async raw JSON-RPC handler.
    pub async fn with_async_handler<F, Fut>(handler: F) -> Self
    where
        F: Fn(Value, HeaderMap) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let messages = Arc::new(Mutex::new(Vec::new()));
        let headers_log = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let seen_messages = Arc::clone(&messages);
        let seen_headers = Arc::clone(&headers_log);
        let handler: RawAsyncHandler =
            Arc::new(move |message, headers| Box::pin(handler(message, headers)));
        let app = Router::new().route(
            "/",
            post(move |headers: HeaderMap, body: Bytes| {
                let seen = Arc::clone(&seen);
                let seen_messages = Arc::clone(&seen_messages);
                let seen_headers = Arc::clone(&seen_headers);
                let handler = Arc::clone(&handler);
                async move {
                    let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    seen.lock().unwrap().push(ReceivedRequest {
                        message: message.clone(),
                        headers: headers.clone(),
                    });
                    seen_messages.lock().unwrap().push(message.clone());
                    seen_headers.lock().unwrap().push(headers.clone());
                    handler(message, headers).await
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{address}"),
            requests,
            messages,
            headers: headers_log,
            task: Some(task),
        }
    }

    /// Returns the server's loopback URL.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Returns a snapshot of all received requests (message + headers).
    #[must_use]
    pub fn requests(&self) -> Vec<ReceivedRequest> {
        self.requests.lock().unwrap().clone()
    }

    /// Returns a shared handle to the recorded requests log.
    #[must_use]
    pub fn requests_arc(&self) -> Arc<Mutex<Vec<ReceivedRequest>>> {
        Arc::clone(&self.requests)
    }

    /// Returns the recorded JSON-RPC message payloads, in arrival order.
    #[must_use]
    pub fn messages(&self) -> Vec<Value> {
        self.messages.lock().unwrap().clone()
    }

    /// Returns a shared handle to the recorded JSON-RPC messages log.
    #[must_use]
    pub fn messages_arc(&self) -> Arc<Mutex<Vec<Value>>> {
        Arc::clone(&self.messages)
    }

    /// Returns the recorded HTTP header maps, in arrival order.
    #[must_use]
    pub fn headers(&self) -> Vec<HeaderMap> {
        self.headers.lock().unwrap().clone()
    }

    /// Returns a shared handle to the recorded HTTP headers log.
    #[must_use]
    pub fn headers_arc(&self) -> Arc<Mutex<Vec<HeaderMap>>> {
        Arc::clone(&self.headers)
    }

    /// Transfers ownership of the background task out of this RAII handle.
    #[must_use]
    pub fn into_task(mut self) -> tokio::task::JoinHandle<()> {
        self.task.take().expect("mcp server task already taken")
    }
}

impl Drop for FakeMcpServer {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{DEFAULT_SESSION_ID, FakeMcpServer};
    use crate::mcp::McpClient;

    #[tokio::test]
    async fn builder_handles_handshake_tool_list_and_tool_call() {
        let server = FakeMcpServer::builder()
            .server_name("docs")
            .tool("search", json!({"readOnlyHint": true}))
            .on_tool_call(|message| {
                let query = message["params"]["arguments"]["q"]
                    .as_str()
                    .unwrap_or_default();
                json!({"content": [{"type": "text", "text": format!("found:{query}")}]})
            })
            .start()
            .await;

        let mut client =
            McpClient::new(server.url(), Some("tok"), crate::SecurityPolicy::default()).unwrap();
        client.open().await.unwrap();
        let tools = client.tools().await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "search");
        let answer = client.call("search", &json!({"q": "rust"})).await.unwrap();
        assert_eq!(
            answer.content,
            vec![crate::mcp::McpContent::Text("found:rust".to_owned())]
        );

        let requests = server.requests();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0].header("authorization"), Some("Bearer tok"));
        assert_eq!(
            requests[1].header("mcp-session-id"),
            Some(DEFAULT_SESSION_ID)
        );
    }
}
