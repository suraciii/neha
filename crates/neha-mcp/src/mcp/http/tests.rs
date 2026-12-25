use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode, header::CONTENT_TYPE};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::{McpClient, McpError};
use crate::mcp::{
    APP_MIME_TYPE, DEFAULT_APP_CSP, MAX_ANSWER_BYTES, McpContent, PROTOCOL_VERSION,
    SUPPORTED_PROTOCOL_VERSIONS, UiCsp,
};
use crate::test_support::{
    DEFAULT_SESSION_ID as SESSION, FakeMcpServer, ReceivedRequest as Received,
    empty_response as empty, event_stream, handshake_response as handshake, json_response,
    rpc_result, sse_messages as sse,
};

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
    let fake = FakeMcpServer::with_handler(move |message, headers| {
        log.lock().unwrap().push(Received {
            message: message.clone(),
            headers: headers.clone(),
        });
        answer(message, headers)
    })
    .await;
    (fake.url().to_owned(), fake.into_task())
}

fn rpc_error(id: &Value, message: &str) -> Response {
    crate::test_support::rpc_error(id, -32603, message)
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
    let mut client =
        McpClient::new(&url, Some("secret-token"), crate::SecurityPolicy::default()).unwrap();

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
    let mut client = McpClient::new(&url, Some("secret-token"), crate::SecurityPolicy::default())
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
                Some("page-2") => rpc_result(&message["id"], json!({"tools": [{"name": "fetch"}]})),
                Some(other) => panic!("the client sent an unexpected cursor: {other}"),
            }
        }),
    )
    .await;
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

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
        let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

        let error = client.open().await.unwrap_err();

        assert!(
            matches!(error, McpError::NotConnected { status: code } if code == status.as_u16()),
            "{error}"
        );
        task.abort();
    }
}

#[tokio::test]
async fn a_server_failure_is_upstream_unavailable() {
    let (url, task) = server(
        log(),
        Arc::new(|_: &Value, _: &HeaderMap| empty(StatusCode::INTERNAL_SERVER_ERROR)),
    )
    .await;
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

    let error = client.open().await.unwrap_err();

    assert!(
        matches!(error, McpError::UpstreamUnavailable { status: 500, .. }),
        "{error}"
    );
    task.abort();
}

#[tokio::test]
async fn read_only_probes_retry_once_on_short_429_and_503_while_tool_calls_never_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let init_attempts = Arc::new(AtomicUsize::new(0));
    let list_attempts = Arc::new(AtomicUsize::new(0));
    let call_attempts = Arc::new(AtomicUsize::new(0));
    let init_counter = Arc::clone(&init_attempts);
    let list_counter = Arc::clone(&list_attempts);
    let call_counter = Arc::clone(&call_attempts);

    let (url, task) = server(
        log(),
        Arc::new(move |message: &Value, _: &HeaderMap| {
            let method = message["method"].as_str().unwrap_or_default();
            match method {
                "initialize" => {
                    if init_counter.fetch_add(1, Ordering::SeqCst) == 0 {
                        let mut response = empty(StatusCode::TOO_MANY_REQUESTS);
                        response
                            .headers_mut()
                            .insert("retry-after", "0".parse().unwrap());
                        return response;
                    }
                    json_response(
                        json!({
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "result": {
                                "protocolVersion": crate::mcp::PROTOCOL_VERSION,
                                "capabilities": {"tools": {}},
                                "serverInfo": {"name": "flaky"}
                            }
                        })
                        .to_string(),
                    )
                }
                "notifications/initialized" => empty(StatusCode::ACCEPTED),
                "tools/list" => {
                    if list_counter.fetch_add(1, Ordering::SeqCst) == 0 {
                        return empty(StatusCode::SERVICE_UNAVAILABLE);
                    }
                    json_response(
                        json!({
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "result": {"tools": [{"name": "ping", "inputSchema": {"type": "object"}}]}
                        })
                        .to_string(),
                    )
                }
                "tools/call" => {
                    call_counter.fetch_add(1, Ordering::SeqCst);
                    let mut response = empty(StatusCode::TOO_MANY_REQUESTS);
                    response
                        .headers_mut()
                        .insert("retry-after", "0".parse().unwrap());
                    response
                }
                _ => empty(StatusCode::BAD_REQUEST),
            }
        }),
    )
    .await;

    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
    client.open().await.expect("initialize retries short 429");
    let tools = client.tools().await.expect("tools/list retries 503");
    assert_eq!(tools.len(), 1);
    assert_eq!(init_attempts.load(Ordering::SeqCst), 2);
    assert_eq!(list_attempts.load(Ordering::SeqCst), 2);

    let error = client.call("ping", &json!({})).await.unwrap_err();
    assert!(
        matches!(
            error,
            McpError::RateLimited {
                retry_after_secs: Some(0),
                ..
            }
        ),
        "{error}"
    );
    assert_eq!(
        call_attempts.load(Ordering::SeqCst),
        1,
        "tools/call must never auto-retry on 429"
    );
    task.abort();
}

#[tokio::test]
async fn long_retry_after_is_not_retried_during_discovery() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let attempts = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&attempts);
    let (url, task) = server(
        log(),
        Arc::new(move |_: &Value, _: &HeaderMap| {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut response = empty(StatusCode::TOO_MANY_REQUESTS);
            response
                .headers_mut()
                .insert("retry-after", "30".parse().unwrap());
            response
        }),
    )
    .await;

    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
    let error = client.open().await.unwrap_err();
    assert!(
        matches!(
            error,
            McpError::RateLimited {
                retry_after_secs: Some(30),
                ..
            }
        ),
        "{error}"
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn http_date_retry_after_and_resource_reads_never_auto_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Non-numeric HTTP-date Retry-After is not retried during discovery.
    let date_attempts = Arc::new(AtomicUsize::new(0));
    let date_counter = Arc::clone(&date_attempts);
    let (date_url, date_task) = server(
        log(),
        Arc::new(move |_: &Value, _: &HeaderMap| {
            date_counter.fetch_add(1, Ordering::SeqCst);
            let mut response = empty(StatusCode::TOO_MANY_REQUESTS);
            response.headers_mut().insert(
                "retry-after",
                "Wed, 21 Oct 2026 07:28:00 GMT".parse().unwrap(),
            );
            response
        }),
    )
    .await;
    let mut date_client =
        McpClient::new(&date_url, None, crate::SecurityPolicy::default()).unwrap();
    let error = date_client.open().await.unwrap_err();
    assert!(
        matches!(
            error,
            McpError::RateLimited {
                retry_after_secs: None,
                ..
            }
        ),
        "{error}"
    );
    assert_eq!(date_attempts.load(Ordering::SeqCst), 1);
    date_task.abort();

    // resources/read never auto-retries on 503.
    let read_attempts = Arc::new(AtomicUsize::new(0));
    let read_counter = Arc::clone(&read_attempts);
    let (res_url, res_task) = server(
        log(),
        Arc::new(move |message: &Value, _: &HeaderMap| {
            match message["method"].as_str().unwrap_or_default() {
                "initialize" => json_response(
                    json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {
                            "protocolVersion": crate::mcp::PROTOCOL_VERSION,
                            "capabilities": {},
                            "serverInfo": {"name": "res"}
                        }
                    })
                    .to_string(),
                ),
                "notifications/initialized" => empty(StatusCode::ACCEPTED),
                "resources/read" => {
                    read_counter.fetch_add(1, Ordering::SeqCst);
                    empty(StatusCode::SERVICE_UNAVAILABLE)
                }
                _ => empty(StatusCode::BAD_REQUEST),
            }
        }),
    )
    .await;
    let mut res_client = McpClient::new(&res_url, None, crate::SecurityPolicy::default()).unwrap();
    res_client.open().await.unwrap();
    let err = res_client
        .read_resource("ui://app/index.html")
        .await
        .unwrap_err();
    assert!(
        matches!(err, McpError::UpstreamUnavailable { status: 503, .. }),
        "{err}"
    );
    assert_eq!(read_attempts.load(Ordering::SeqCst), 1);
    res_task.abort();

    // HTTP 503 with numeric `Retry-After: 5` (> 2s) skips short automatic retry.
    let long_503_attempts = Arc::new(AtomicUsize::new(0));
    let long_503_counter = Arc::clone(&long_503_attempts);
    let (long_503_url, long_503_task) = server(
        log(),
        Arc::new(move |_: &Value, _: &HeaderMap| {
            long_503_counter.fetch_add(1, Ordering::SeqCst);
            Response::builder()
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .header(reqwest::header::RETRY_AFTER, "5")
                .body(Body::empty())
                .unwrap()
        }),
    )
    .await;
    let mut long_503_client =
        McpClient::new(&long_503_url, None, crate::SecurityPolicy::default()).unwrap();
    let long_503_err = long_503_client.open().await.unwrap_err();
    assert!(
        matches!(
            long_503_err,
            McpError::UpstreamUnavailable {
                status: 503,
                retry_after_secs: Some(5),
                ..
            }
        ),
        "{long_503_err}"
    );
    assert_eq!(long_503_attempts.load(Ordering::SeqCst), 1);
    long_503_task.abort();
}

#[tokio::test]
async fn expired_session_rehandshake_respects_remaining_timeout_budget() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_seen = Arc::clone(&calls);
    let expired_once = Arc::new(AtomicBool::new(false));
    let expired_flag = Arc::clone(&expired_once);
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(message): axum::Json<Value>| {
            let calls_seen = Arc::clone(&calls_seen);
            let expired_flag = Arc::clone(&expired_flag);
            async move {
                let method = message["method"].as_str().unwrap_or_default().to_owned();
                let n = calls_seen.fetch_add(1, Ordering::SeqCst);
                if method == "initialize" && n == 0 {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .header("Mcp-Session-Id", "sess-1")
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": message["id"],
                                "result": {
                                    "protocolVersion": crate::mcp::PROTOCOL_VERSION,
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "slow-reopen"}
                                }
                            })
                            .to_string(),
                        ))
                        .unwrap();
                }
                if method == "notifications/initialized" {
                    return empty(StatusCode::ACCEPTED);
                }
                if method == "tools/list" {
                    if !expired_flag.swap(true, Ordering::SeqCst) {
                        // Spend more than half the caller's budget before expiring the session.
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        return empty(StatusCode::NOT_FOUND);
                    }
                    return json_response(
                        json!({
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "result": {"tools": []}
                        })
                        .to_string(),
                    );
                }
                if method == "initialize" {
                    // Takes 250ms: exceeds the ~150ms remaining budget (so it
                    // times out with the fix) but fits inside a fresh 400ms
                    // budget (so it would succeed without the fix).
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header(reqwest::header::CONTENT_TYPE, "application/json")
                        .header("Mcp-Session-Id", "sess-2")
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": message["id"],
                                "result": {
                                    "protocolVersion": crate::mcp::PROTOCOL_VERSION,
                                    "capabilities": {"tools": {}},
                                    "serverInfo": {"name": "slow-reopen"}
                                }
                            })
                            .to_string(),
                        ))
                        .unwrap();
                }
                empty(StatusCode::INTERNAL_SERVER_ERROR)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut client = McpClient::new(
        &format!("http://{addr}"),
        None,
        crate::SecurityPolicy::default(),
    )
    .unwrap()
    .with_timeout(Duration::from_millis(400));
    client.open().await.unwrap();

    // Must time out during re-handshake rather than succeeding on a fresh 400ms budget.
    let error = client.tools().await.unwrap_err();
    assert!(matches!(error, McpError::Unreachable(_)), "{error}");
    task.abort();
}

#[tokio::test]
async fn timed_out_rehandshake_during_initialized_notify_resets_session_headers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let init_session_headers: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let headers_seen = Arc::clone(&init_session_headers);
    let init_count = Arc::new(AtomicUsize::new(0));
    let inits = Arc::clone(&init_count);
    let notify_count = Arc::new(AtomicUsize::new(0));
    let notifies = Arc::clone(&notify_count);
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(
            move |headers: HeaderMap, axum::Json(message): axum::Json<Value>| {
                let headers_seen = Arc::clone(&headers_seen);
                let inits = Arc::clone(&inits);
                let notifies = Arc::clone(&notifies);
                async move {
                    let method = message["method"].as_str().unwrap_or_default().to_owned();
                    match method.as_str() {
                        "initialize" => {
                            let session = headers
                                .get("mcp-session-id")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned);
                            headers_seen.lock().unwrap().push(session);
                            let n = inits.fetch_add(1, Ordering::SeqCst);
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(reqwest::header::CONTENT_TYPE, "application/json")
                                .header("Mcp-Session-Id", format!("sess-{}", n + 1))
                                .body(Body::from(
                                    json!({
                                        "jsonrpc": "2.0",
                                        "id": message["id"],
                                        "result": {
                                            "protocolVersion": crate::mcp::PROTOCOL_VERSION,
                                            "capabilities": {"tools": {}},
                                            "serverInfo": {"name": "reset-check"}
                                        }
                                    })
                                    .to_string(),
                                ))
                                .unwrap()
                        }
                        "notifications/initialized" => {
                            let n = notifies.fetch_add(1, Ordering::SeqCst);
                            if n == 1 {
                                // Second handshake stalls inside `notifications/initialized`.
                                tokio::time::sleep(Duration::from_millis(500)).await;
                            }
                            empty(StatusCode::ACCEPTED)
                        }
                        "tools/list" => empty(StatusCode::NOT_FOUND),
                        _ => empty(StatusCode::BAD_REQUEST),
                    }
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut client = McpClient::new(
        &format!("http://{addr}"),
        None,
        crate::SecurityPolicy::default(),
    )
    .unwrap()
    .with_timeout(Duration::from_millis(120));
    client.open().await.unwrap();
    // Triggers 404 -> re-handshake -> times out inside `notifications/initialized`.
    let err = client.tools().await.unwrap_err();
    assert!(matches!(err, McpError::Unreachable(_)), "{err}");

    // A subsequent fresh `open()` must NOT send the stale `sess-2` header.
    client.open().await.unwrap();
    let recorded = init_session_headers.lock().unwrap().clone();
    assert_eq!(recorded, vec![None, None, None]);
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
    let mut client =
        McpClient::new(&url, Some("secret-token"), crate::SecurityPolicy::default()).unwrap();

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
    // Keep a bound-but-unlistening socket alive so the ephemeral port stays
    // reserved and refuses connections at once without a bind-and-drop race.
    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let address = reserved.local_addr().unwrap();
    let mut client = McpClient::new(
        &format!("http://{address}"),
        None,
        crate::SecurityPolicy::default(),
    )
    .unwrap();

    let error = client.open().await.unwrap_err();

    assert!(matches!(error, McpError::Unreachable(_)), "{error}");
    drop(reserved);
}

#[tokio::test]
async fn a_server_error_hides_the_credential_and_the_configured_headers() {
    let (url, task) = server(
        log(),
        Arc::new(|message: &Value, headers: &HeaderMap| {
            let echo = format!(
                "{} {}",
                header(headers, "authorization").unwrap_or_default(),
                header(headers, "x-tenant").unwrap_or_default()
            );
            rpc_error(&message["id"], &echo)
        }),
    )
    .await;
    let configured: BTreeMap<String, String> =
        [("x-tenant".to_owned(), "tenant-secret-value".to_owned())]
            .into_iter()
            .collect();
    let mut client = McpClient::new(&url, Some("secret-token"), crate::SecurityPolicy::default())
        .unwrap()
        .with_headers(&configured);

    let error = client.open().await.unwrap_err();

    assert!(matches!(&error, McpError::Protocol(_)), "{error}");
    let text = error.to_string();
    assert!(!text.contains("secret-token"), "{text}");
    assert!(!text.contains("tenant-secret-value"), "{text}");
    assert!(
        text.contains(crate::redact::REDACTED),
        "the echoed value is replaced by the redaction marker: {text}"
    );
    task.abort();
}

#[test]
fn a_strict_policy_refuses_a_loopback_server_url() {
    let strict = crate::SecurityPolicy {
        allow_private_endpoints: false,
        ..Default::default()
    };
    assert!(matches!(
        McpClient::new("http://127.0.0.1:8080/mcp", None, strict.clone()),
        Err(McpError::Protocol(_))
    ));
    assert!(McpClient::new("https://example.com/mcp", None, strict).is_ok());
}

#[tokio::test]
async fn new_rejects_a_url_that_is_not_https_or_loopback_http() {
    assert!(matches!(
        McpClient::new("", None, crate::SecurityPolicy::default()),
        Err(McpError::Protocol(_))
    ));
    assert!(matches!(
        McpClient::new("not a url", None, crate::SecurityPolicy::default()),
        Err(McpError::Protocol(_))
    ));
    assert!(matches!(
        McpClient::new(
            "http://example.com/mcp",
            None,
            crate::SecurityPolicy::default()
        ),
        Err(McpError::Protocol(_))
    ));
    assert!(matches!(
        McpClient::new(
            "ftp://127.0.0.1/mcp",
            None,
            crate::SecurityPolicy::default()
        ),
        Err(McpError::Protocol(_))
    ));
    assert!(
        McpClient::new(
            "https://example.com/mcp",
            None,
            crate::SecurityPolicy::default()
        )
        .is_ok()
    );
    assert!(
        McpClient::new(
            "http://127.0.0.1:8080/mcp",
            None,
            crate::SecurityPolicy::default()
        )
        .is_ok()
    );
    assert!(
        McpClient::new(
            "http://localhost:8080/mcp",
            None,
            crate::SecurityPolicy::default()
        )
        .is_ok()
    );
    assert!(
        McpClient::new(
            "http://[::1]:8080/mcp",
            None,
            crate::SecurityPolicy::default()
        )
        .is_ok()
    );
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

    let error = client.open().await.unwrap_err();

    assert!(
        matches!(error, McpError::Protocol(ref message) if message == "the server's answer is too large"),
        "{error}"
    );
    task.abort();
}
#[tokio::test]
async fn a_handshake_version_this_client_does_not_speak_is_refused() {
    for version in ["2024-11-05", "2025-04-01", "2026-01-01"] {
        let (url, task) = server(
            log(),
            Arc::new(move |message: &Value, _: &HeaderMap| {
                match message.get("method").and_then(Value::as_str) {
                    Some("initialize") => json_response(
                        json!({
                            "jsonrpc": "2.0",
                            "id": message["id"],
                            "result": {
                                "protocolVersion": version,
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
        let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

        let error = client.open().await.unwrap_err();
        assert!(
            matches!(error, McpError::Protocol(ref message) if message == crate::mcp::VERSION_MISMATCH),
            "{version}: {error}"
        );
        task.abort();
    }
}

#[tokio::test]
async fn a_handshake_that_names_no_protocol_version_is_refused() {
    let (url, task) = server(
        log(),
        Arc::new(|message: &Value, _: &HeaderMap| {
            match message.get("method").and_then(Value::as_str) {
                Some("initialize") => json_response(
                    json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

    let error = client.open().await.unwrap_err();
    assert!(
        matches!(error, McpError::Protocol(ref message) if message == crate::mcp::VERSION_MISSING),
        "{error}"
    );
    task.abort();
}

#[tokio::test]
async fn every_supported_protocol_version_is_accepted_and_sent_after_the_handshake() {
    for version in SUPPORTED_PROTOCOL_VERSIONS {
        for streamed in [false, true] {
            let log = log();
            let (url, task) = server(
                log.clone(),
                Arc::new(move |message: &Value, _: &HeaderMap| {
                    match message.get("method").and_then(Value::as_str) {
                        Some("initialize") => {
                            let result = json!({
                                "protocolVersion": version,
                                "capabilities": {},
                                "serverInfo": {"name": "fake", "version": "1.0.0"},
                            });
                            if streamed {
                                let answer = json!({
                                    "jsonrpc": "2.0",
                                    "id": message["id"],
                                    "result": result,
                                });
                                event_stream(sse(&[answer]))
                            } else {
                                rpc_result(&message["id"], result)
                            }
                        }
                        Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                        Some("tools/list") => rpc_result(&message["id"], json!({"tools": []})),
                        other => panic!("unexpected method: {other:?}"),
                    }
                }),
            )
            .await;
            let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

            let details = client.open_details().await.unwrap();
            assert_eq!(
                details.protocol_version, version,
                "{version} streamed={streamed}"
            );
            client.tools().await.unwrap();

            let requests = received(&log);
            assert_eq!(
                header(&requests[0].headers, "mcp-protocol-version"),
                None,
                "{version}: the handshake names no revision before negotiation"
            );
            assert_eq!(
                header(&requests[1].headers, "mcp-protocol-version"),
                Some(version),
                "{version} streamed={streamed}: the notification carries the negotiated revision"
            );
            let list = requests
                .iter()
                .find(|request| request.message["method"] == "tools/list")
                .expect("the tools listing arrived");
            assert_eq!(
                header(&list.headers, "mcp-protocol-version"),
                Some(version),
                "{version} streamed={streamed}: a later request carries the negotiated revision"
            );
            task.abort();
        }
    }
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
    client.open().await.unwrap();

    let tools = client.tools().await.unwrap();

    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["chart", "flat", "hidden", "both", "elsewhere"],
        "the transport reads every tool and keeps who may see it"
    );
    assert!(
        tools[0].model_visible && tools[0].app_visible,
        "a declaration without visibility names both readers"
    );
    assert!(
        !tools[2].model_visible && tools[2].app_visible,
        "a tool only an app sees is read with that visibility"
    );
    assert!(
        tools[3].model_visible && tools[3].app_visible,
        "a tool that names both readers keeps both"
    );
    assert_eq!(tools[0].ui_resource.as_deref(), Some("ui://charts/bar"));
    assert_eq!(
        tools[1].ui_resource.as_deref(),
        Some("ui://charts/flat"),
        "the deprecated flat key still names the app"
    );
    assert_eq!(
        tools[2].ui_resource.as_deref(),
        Some("ui://charts/hidden"),
        "an app-only tool still names the app that renders it"
    );
    assert_eq!(tools[3].ui_resource, None);
    assert_eq!(
        tools[4].ui_resource, None,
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
    let mut client =
        McpClient::new(&url, Some("secret-token"), crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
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

#[tokio::test]
async fn open_details_reads_the_server_info_the_handshake_names() {
    let (url, task) = server(
        log(),
        Arc::new(|message: &Value, _: &HeaderMap| {
            match message.get("method").and_then(Value::as_str) {
                Some("initialize") => json_response(
                    json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {
                            "protocolVersion": PROTOCOL_VERSION,
                            "capabilities": {"tools": {}},
                            "serverInfo": {
                                "name": "drawio",
                                "title": "Draw.io",
                                "version": "1.2.3",
                                "description": "Diagrams",
                                "websiteUrl": "https://draw.io/",
                                "icons": [
                                    {"src": "https://draw.io/icon.png", "mimeType": "image/png"},
                                    {"src": "https://draw.io/icon.svg"},
                                ],
                            },
                        },
                    })
                    .to_string(),
                ),
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                _ => rpc_result(&message["id"], json!({})),
            }
        }),
    )
    .await;
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
    assert!(client.server_info().is_none());

    let details = client.open_details().await.unwrap();

    assert_eq!(details.protocol_version, PROTOCOL_VERSION);
    assert!(details.tools_supported);
    assert_eq!(details.server_info.name, "drawio");
    assert_eq!(details.server_info.title.as_deref(), Some("Draw.io"));
    assert_eq!(details.server_info.version.as_deref(), Some("1.2.3"));
    assert_eq!(details.server_info.description.as_deref(), Some("Diagrams"));
    assert_eq!(
        details.server_info.website_url.as_deref(),
        Some("https://draw.io/")
    );
    assert_eq!(details.server_info.icons.len(), 2);
    assert_eq!(details.server_info.icons[0].src, "https://draw.io/icon.png");
    assert_eq!(
        details.server_info.icons[0].mime_type.as_deref(),
        Some("image/png")
    );
    assert_eq!(details.server_info.icons[1].mime_type, None);
    assert_eq!(client.server_info(), Some(&details.server_info));
    // A second open answers with the handshake the client already read.
    assert_eq!(client.open_details().await.unwrap(), details);

    let mut plain = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
    plain.open().await.unwrap();
    assert_eq!(
        plain.server_info().map(|info| info.name.as_str()),
        Some("drawio"),
        "open keeps its answer while recording the server info"
    );
    task.abort();
}

#[tokio::test]
async fn open_details_tolerates_a_server_without_server_info() {
    let (url, task) = server(
        log(),
        Arc::new(|message: &Value, _: &HeaderMap| {
            match message.get("method").and_then(Value::as_str) {
                Some("initialize") => rpc_result(
                    &message["id"],
                    json!({"protocolVersion": PROTOCOL_VERSION, "capabilities": {}}),
                ),
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                _ => rpc_result(&message["id"], json!({})),
            }
        }),
    )
    .await;
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();

    let details = client.open_details().await.unwrap();

    assert_eq!(details.server_info, super::ServerInfo::default());
    assert!(!details.tools_supported);
    assert_eq!(client.server_info(), Some(&super::ServerInfo::default()));
    task.abort();
}

#[tokio::test]
async fn a_forgotten_session_is_re_handshaken_transparently() {
    let log = log();
    let sessions = Arc::new(Mutex::new(0_u32));
    let forgot = Arc::new(Mutex::new(false));
    let forgot_server = Arc::clone(&forgot);
    let (url, task) = server(
        log.clone(),
        Arc::new(move |message: &Value, headers: &HeaderMap| {
            match message.get("method").and_then(Value::as_str) {
                Some("initialize") => {
                    let mut count = sessions.lock().unwrap();
                    *count += 1;
                    let session = format!("session-{count}");
                    Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .header("mcp-session-id", session)
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": message["id"],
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
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                Some("tools/call") => {
                    if *forgot_server.lock().unwrap()
                        && header(headers, "mcp-session-id") == Some("session-1")
                    {
                        return empty(StatusCode::NOT_FOUND);
                    }
                    rpc_result(
                        &message["id"],
                        json!({"content": [{"type": "text", "text": "ok"}]}),
                    )
                }
                _ => rpc_result(&message["id"], json!({})),
            }
        }),
    )
    .await;
    let mut client = McpClient::new(&url, None, crate::SecurityPolicy::default()).unwrap();
    client.open().await.unwrap();
    *forgot.lock().unwrap() = true;

    let answer = client.call("echo", &json!({})).await.unwrap();

    assert!(!answer.is_error);
    assert_eq!(answer.content, vec![McpContent::Text("ok".to_owned())]);
    let requests = received(&log);
    let methods: Vec<&str> = requests
        .iter()
        .filter_map(|request| request.message["method"].as_str())
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "notifications/initialized",
            "tools/call",
            "initialize",
            "notifications/initialized",
            "tools/call",
        ],
        "a 404 on the cached session re-handshakes once and retries the call"
    );
    assert_eq!(
        header(&requests[2].headers, "mcp-session-id"),
        Some("session-1")
    );
    assert_eq!(
        header(&requests[5].headers, "mcp-session-id"),
        Some("session-2")
    );
    assert_ne!(requests[2].message["id"], requests[5].message["id"]);

    // The renewed session is cached as open: another call needs no handshake.
    let answer = client.call("echo", &json!({})).await.unwrap();
    assert!(!answer.is_error);
    let requests = received(&log);
    assert_eq!(requests.len(), 7, "the renewed session serves later calls");
    assert_eq!(
        header(&requests[6].headers, "mcp-session-id"),
        Some("session-2")
    );
    task.abort();
}

#[tokio::test]
async fn one_run_reuses_its_session_and_a_rotated_credential_replaces_it() {
    let log = log();
    let (url, task) = server(
        log.clone(),
        Arc::new(|message: &Value, _: &HeaderMap| {
            if let Some(response) = handshake(message) {
                return response;
            }
            rpc_result(
                &message["id"],
                json!({"content": [{"type": "text", "text": "ok"}]}),
            )
        }),
    )
    .await;
    let security = crate::SecurityPolicy::default();
    let headers = BTreeMap::new();
    let run = neha::id::Id::new();
    let first =
        crate::mcp::session_client(run, &url, Some("token-a"), &headers, security.clone()).unwrap();
    let same =
        crate::mcp::session_client(run, &url, Some("token-a"), &headers, security.clone()).unwrap();
    assert!(Arc::ptr_eq(&first, &same));
    {
        let mut client = first.lock().await;
        client.open().await.unwrap();
        client.call("echo", &json!({})).await.unwrap();
    }
    {
        let mut client = same.lock().await;
        client.open().await.unwrap();
        client.call("echo", &json!({})).await.unwrap();
    }
    let requests = received(&log);
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.message["method"] == "initialize")
            .count(),
        1,
        "a second call in the same Run reuses the initialized session"
    );
    let calls: Vec<_> = requests
        .iter()
        .filter(|request| request.message["method"] == "tools/call")
        .collect();
    assert_eq!(calls.len(), 2);
    assert!(
        calls
            .iter()
            .all(|request| header(&request.headers, "mcp-session-id") == Some(SESSION))
    );
    assert!(
        calls
            .iter()
            .all(|request| header(&request.headers, "authorization") == Some("Bearer token-a"))
    );

    // Another Run keeps its own session even with the same server and token.
    let other = crate::mcp::session_client(
        neha::id::Id::new(),
        &url,
        Some("token-a"),
        &headers,
        security.clone(),
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&first, &other));
    {
        let mut client = other.lock().await;
        client.open().await.unwrap();
    }
    assert_eq!(
        received(&log)
            .iter()
            .filter(|request| request.message["method"] == "initialize")
            .count(),
        2,
        "another Run handshakes its own session"
    );

    // A rotated credential names a new session and drops the old one.
    let rotated =
        crate::mcp::session_client(run, &url, Some("token-b"), &headers, security.clone()).unwrap();
    assert!(!Arc::ptr_eq(&first, &rotated));
    {
        let mut client = rotated.lock().await;
        client.open().await.unwrap();
        client.call("echo", &json!({})).await.unwrap();
    }
    let requests = received(&log);
    let last = requests.last().unwrap();
    assert_eq!(
        header(&last.headers, "authorization"),
        Some("Bearer token-b")
    );
    assert_eq!(header(&last.headers, "mcp-session-id"), Some(SESSION));
    let reopened =
        crate::mcp::session_client(run, &url, Some("token-a"), &headers, security).unwrap();
    assert!(
        !Arc::ptr_eq(&first, &reopened),
        "the rotated session replaced the old entry"
    );
    task.abort();
}

#[tokio::test]
async fn a_cached_session_rehandshakes_when_the_server_forgets_it() {
    let log = log();
    let sessions = Arc::new(Mutex::new(0_u32));
    let forgot = Arc::new(Mutex::new(false));
    let forgot_server = Arc::clone(&forgot);
    let (url, task) = server(
        log.clone(),
        Arc::new(move |message: &Value, headers: &HeaderMap| {
            match message.get("method").and_then(Value::as_str) {
                Some("initialize") => {
                    let mut count = sessions.lock().unwrap();
                    *count += 1;
                    let session = format!("session-{count}");
                    Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .header("mcp-session-id", session)
                        .body(Body::from(
                            json!({
                                "jsonrpc": "2.0",
                                "id": message["id"],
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
                Some("notifications/initialized") => empty(StatusCode::ACCEPTED),
                Some("tools/call") => {
                    if *forgot_server.lock().unwrap()
                        && header(headers, "mcp-session-id") == Some("session-1")
                    {
                        return empty(StatusCode::NOT_FOUND);
                    }
                    rpc_result(
                        &message["id"],
                        json!({"content": [{"type": "text", "text": "ok"}]}),
                    )
                }
                _ => rpc_result(&message["id"], json!({})),
            }
        }),
    )
    .await;
    let run = neha::id::Id::new();
    let headers = BTreeMap::new();
    let security = crate::SecurityPolicy::default();
    let cached = crate::mcp::session_client(run, &url, None, &headers, security.clone()).unwrap();
    {
        let mut client = cached.lock().await;
        client.open().await.unwrap();
        assert!(!client.call("echo", &json!({})).await.unwrap().is_error);
    }
    *forgot.lock().unwrap() = true;
    {
        let mut client = cached.lock().await;
        assert!(
            !client.call("echo", &json!({})).await.unwrap().is_error,
            "the cached client re-handshakes instead of returning the 404"
        );
        assert_eq!(client.session_id.as_deref(), Some("session-2"));
    }
    let again = crate::mcp::session_client(run, &url, None, &headers, security).unwrap();
    assert!(
        Arc::ptr_eq(&cached, &again),
        "the re-handshaken client stays cached for the Run"
    );
    assert_eq!(
        received(&log)
            .iter()
            .filter(|request| request.message["method"] == "initialize")
            .count(),
        2,
        "one handshake opened the session and one replaced the forgotten one"
    );
    task.abort();
}

#[test]
fn one_outbound_policy_shares_one_http_pool_and_with_http_client_injects_it() {
    let first = super::shared_http_client(&crate::SecurityPolicy::default()).unwrap();
    let second = super::shared_http_client(&crate::SecurityPolicy::default()).unwrap();
    assert!(
        Arc::ptr_eq(&first, &second),
        "one policy shares one MCP connection pool"
    );
    let strict = crate::SecurityPolicy {
        allow_private_endpoints: false,
        ..Default::default()
    };
    let strict_pool = super::shared_http_client(&strict).unwrap();
    assert!(
        !Arc::ptr_eq(&first, &strict_pool),
        "different egress policies keep separate pools"
    );
    let injected = McpClient::with_http_client(
        "https://example.com/mcp",
        None,
        crate::SecurityPolicy::default(),
        Arc::clone(&first),
    )
    .unwrap();
    assert!(Arc::ptr_eq(injected.http_client_for_test(), &first));
    let default = McpClient::new(
        "https://example.com/mcp",
        None,
        crate::SecurityPolicy::default(),
    )
    .unwrap();
    assert!(
        Arc::ptr_eq(default.http_client_for_test(), &first),
        "the constructor reuses the process-shared pool"
    );
}

#[tokio::test]
async fn the_shared_pool_never_follows_a_redirect() {
    let target_log = log();
    let (target, target_task) = server(
        target_log.clone(),
        Arc::new(|message: &Value, _: &HeaderMap| rpc_result(&message["id"], json!({}))),
    )
    .await;
    let location = target.clone();
    let redirect = FakeMcpServer::with_handler(move |_, _| {
        Response::builder()
            .status(StatusCode::FOUND)
            .header("location", location.as_str())
            .body(Body::empty())
            .unwrap()
    })
    .await;
    let mut client = McpClient::new(
        redirect.url(),
        Some("secret-token"),
        crate::SecurityPolicy::default(),
    )
    .unwrap();

    let error = client.open().await.unwrap_err();

    assert!(
        matches!(error, McpError::Protocol(ref message) if message == "the MCP server answered with HTTP 302"),
        "{error}"
    );
    assert!(
        received(&target_log).is_empty(),
        "the redirect target was never called"
    );
    drop(redirect);
    target_task.abort();
}

#[tokio::test]
async fn a_strict_policy_pool_refuses_a_hostname_resolving_to_loopback() {
    let log = log();
    let (url, task) = server(
        log.clone(),
        Arc::new(|message: &Value, _: &HeaderMap| handshake(message).unwrap()),
    )
    .await;
    let strict = crate::SecurityPolicy {
        allow_private_endpoints: false,
        ..Default::default()
    };
    assert!(matches!(
        McpClient::new(&url, None, strict.clone()),
        Err(McpError::Protocol(_))
    ));
    let port = url.rsplit(':').next().expect("the fake server's port");
    let mut client = McpClient::new(&format!("http://localhost:{port}"), None, strict).unwrap();

    let error = client.open().await.unwrap_err();

    assert!(matches!(error, McpError::Unreachable(_)), "{error}");
    assert!(
        received(&log).is_empty(),
        "the loopback answer was refused before any request"
    );
    task.abort();
}
