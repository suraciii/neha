//! A small loopback CDP client for the Worker browser.
//!
//! Chromium exposes its DevTools protocol on `127.0.0.1:<9220 + display>` inside
//! the Worker container. This module discovers page targets over HTTP, attaches
//! one page WebSocket, and speaks JSON-RPC with bounded frames and timeouts.
//! It deliberately keeps no event buffer: every event is dropped as soon as it
//! is parsed, so an event flood cannot grow memory.

use std::fmt::Write as _;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use serde::Deserialize;
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use zeroize::Zeroizing;

/// The largest CDP message this client reads or sends.
///
/// A normal page event or script result is far smaller; a larger message is a
/// sign the target is flooding the socket or a snapshot grew past its bound,
/// and dropping the connection is safer than buffering it.
pub const MAX_CDP_MESSAGE_BYTES: usize = 2 * 1024 * 1024;

/// How long the HTTP target discovery may take.
const HTTP_TIMEOUT: Duration = Duration::from_secs(2);

/// How long establishing the page WebSocket may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// How long one CDP command waits for its matching response.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(8);

/// The largest HTTP discovery answer this client reads.
const MAX_HTTP_BYTES: usize = 512 * 1024;

/// One open page target as `/json/list` describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageTarget {
    /// The DevTools target identifier.
    pub id: String,
    /// The document title Chromium currently knows.
    pub title: String,
    /// The document URL Chromium currently knows.
    pub url: String,
}

#[derive(Deserialize)]
struct RawTarget {
    id: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
}

/// What one CDP command failure means.
#[derive(Debug)]
pub enum CdpError {
    /// The socket closed, a frame was too large, or JSON was malformed.
    Transport(String),
    /// No matching response arrived before the deadline.
    Timeout,
    /// Chromium answered with a protocol error object.
    Command {
        /// The CDP error code.
        code: i64,
        /// The CDP error message, bounded to a short readable line.
        message: String,
    },
    /// The page evaluated the script and it threw; the connection is healthy.
    Script(String),
}

impl std::fmt::Display for CdpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => formatter.write_str(message),
            Self::Timeout => formatter.write_str("timed out"),
            Self::Command { code, message } => write!(formatter, "CDP error {code}: {message}"),
            Self::Script(message) => formatter.write_str(message),
        }
    }
}

impl CdpError {
    /// Whether the error says the execution context no longer exists.
    ///
    /// A navigation or renderer replacement destroys the isolated world; the
    /// caller turns that into a recoverable stale snapshot or a fresh context.
    #[must_use]
    pub fn context_lost(&self) -> bool {
        let Self::Command { message, .. } = self else {
            return false;
        };
        let message = message.to_ascii_lowercase();
        message.contains("cannot find context")
            || message.contains("execution context was destroyed")
            || message.contains("no execution context")
            || message.contains("inspected target navigated")
            || message.contains("target closed")
            || message.contains("session with given id not found")
    }

    /// Whether the error is a connection problem rather than a CDP command one.
    #[must_use]
    pub fn is_transport(&self) -> bool {
        matches!(self, Self::Transport(_) | Self::Timeout)
    }
}

/// One connected page-target WebSocket.
pub struct CdpClient {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    next_id: u64,
}

impl CdpClient {
    /// Opens the page target's loopback WebSocket.
    ///
    /// # Errors
    ///
    /// Returns a transport message when the target id is invalid or Chromium
    /// does not accept the WebSocket within the connect deadline.
    pub async fn connect(port: u16, target_id: &str) -> Result<Self, CdpError> {
        if target_id.is_empty()
            || target_id.len() > 128
            || target_id.chars().any(|character| {
                character.is_control()
                    || character.is_whitespace()
                    || matches!(character, '/' | '?' | '#' | '\\')
            })
        {
            return Err(CdpError::Transport(
                "the browser page target id is malformed".to_owned(),
            ));
        }
        let url = format!("ws://127.0.0.1:{port}/devtools/page/{target_id}");
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_CDP_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_CDP_MESSAGE_BYTES));
        let connected = tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio_tungstenite::connect_async_with_config(url, Some(config), true),
        )
        .await
        .map_err(|_| CdpError::Timeout)?
        .map_err(|error| CdpError::Transport(short(&error.to_string())))?;
        Ok(Self {
            socket: connected.0,
            next_id: 1,
        })
    }

    /// Sends one JSON-RPC command and waits for its matching response.
    ///
    /// Events and responses to earlier commands are ignored without keeping a
    /// copy. The request's serialization buffer is cleared on drop because a
    /// browser command may carry a Vault secret.
    ///
    /// # Errors
    ///
    /// Returns the transport error, timeout, or the CDP error object.
    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let params = serde_json::to_string(&params)
            .map_err(|error| CdpError::Transport(error.to_string()))?;
        self.call_serialized(method, Zeroizing::new(params), timeout)
            .await
    }

    /// Sends one JSON-RPC command whose parameters are already serialized in
    /// a buffer that clears on drop.
    ///
    /// Secret-bearing commands use this path so their plaintext never passes
    /// through an ordinary `serde_json::Value` or `String`.
    ///
    /// # Errors
    ///
    /// Returns the transport error, timeout, or the CDP error object.
    pub async fn call_serialized(
        &mut self,
        method: &str,
        params: Zeroizing<String>,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let method_json = serde_json::to_string(method)
            .map_err(|error| CdpError::Transport(error.to_string()))?;
        let mut serialized = Zeroizing::new(String::with_capacity(params.len() + 96));
        serialized.push_str("{\"id\":");
        write!(&mut *serialized, "{id}").map_err(|_| {
            CdpError::Transport("the browser command could not be built".to_owned())
        })?;
        serialized.push_str(",\"method\":");
        serialized.push_str(&method_json);
        serialized.push_str(",\"params\":");
        serialized.push_str(&params);
        serialized.push('}');
        // The standalone parameter buffer dies before any I/O wait; only the
        // clearing request buffer remains until the frame is handed to the socket.
        drop(params);
        if serialized.len() > MAX_CDP_MESSAGE_BYTES {
            return Err(CdpError::Transport(
                "the browser command is too large".to_owned(),
            ));
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let sent = tokio::time::timeout_at(
            deadline,
            self.socket.send(Message::Text(serialized.as_str().into())),
        )
        .await;
        drop(serialized);
        sent.map_err(|_| CdpError::Timeout)?
            .map_err(|error| CdpError::Transport(short(&error.to_string())))?;
        loop {
            let message = match tokio::time::timeout_at(deadline, self.socket.next()).await {
                Ok(None) => {
                    return Err(CdpError::Transport(
                        "the browser closed the CDP connection".to_owned(),
                    ));
                }
                Ok(Some(Err(error))) => {
                    return Err(CdpError::Transport(short(&error.to_string())));
                }
                Ok(Some(Ok(message))) => message,
                Err(_) => return Err(CdpError::Timeout),
            };
            let text = match message {
                Message::Text(text) => text,
                Message::Binary(_) => continue,
                Message::Ping(payload) => {
                    match tokio::time::timeout_at(
                        deadline,
                        self.socket.send(Message::Pong(payload)),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            return Err(CdpError::Transport(short(&error.to_string())));
                        }
                        Err(_) => return Err(CdpError::Timeout),
                    }
                    continue;
                }
                Message::Pong(_) | Message::Frame(_) => continue,
                Message::Close(_) => {
                    return Err(CdpError::Transport(
                        "the browser closed the CDP connection".to_owned(),
                    ));
                }
            };
            let response: Value = match serde_json::from_str(text.as_str()) {
                Ok(response) => response,
                Err(_) => continue,
            };
            if response.get("id").and_then(Value::as_u64) != Some(id) {
                // Either an event (no id) or a stale answer to an earlier
                // command. Neither is buffered.
                continue;
            }
            if let Some(error) = response.get("error") {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| "unknown error".to_owned(), short);
                return Err(CdpError::Command { code, message });
            }
            return Ok(response.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

/// Returns a short single-line explanation of a transport error.
fn short(message: &str) -> String {
    let text = message.replace(['\n', '\r'], " ");
    let trimmed = text.trim();
    if trimmed.chars().count() > 180 {
        let mut output: String = trimmed.chars().take(179).collect();
        output.push('…');
        output
    } else {
        trimmed.to_owned()
    }
}

/// A loopback HTTP endpoint under Chromium's DevTools server.
#[derive(Clone)]
pub struct CdpHttp {
    client: reqwest::Client,
    port: u16,
}

impl CdpHttp {
    /// Builds a loopback-only HTTP client that never uses an environment proxy.
    ///
    /// The Worker container may carry egress proxy variables for Chromium; the
    /// daemon's own request to `127.0.0.1` must never be sent through them.
    ///
    /// # Errors
    ///
    /// Returns a message when the HTTP client cannot be built.
    pub fn new(port: u16) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(HTTP_TIMEOUT)
            .connect_timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|error| {
                format!(
                    "the browser HTTP client could not start: {}",
                    short(&error.to_string())
                )
            })?;
        Ok(Self { client, port })
    }

    /// Lists the browser's open page targets in Chromium's order.
    ///
    /// # Errors
    ///
    /// Returns a readable discovery failure.
    pub async fn page_targets(&self) -> Result<Vec<PageTarget>, String> {
        let url = format!("http://127.0.0.1:{}/json/list", self.port);
        let response = tokio::time::timeout(HTTP_TIMEOUT, self.client.get(url).send())
            .await
            .map_err(|_| "timed out".to_owned())?
            .map_err(|error| short(&error.to_string()))?;
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status()));
        }
        let body = read_bounded_body(
            response,
            "the target list is too large",
            "timed out reading the target list",
        )
        .await?;
        let targets: Vec<RawTarget> =
            serde_json::from_slice(&body).map_err(|_| "invalid target list".to_owned())?;
        Ok(targets
            .into_iter()
            .filter(|target| target.kind == "page")
            .map(|target| PageTarget {
                id: target.id,
                title: target.title,
                url: target.url,
            })
            .collect())
    }

    /// Reads `/json/version`, used by the real desktop test and health probes.
    ///
    /// # Errors
    ///
    /// Returns a readable discovery failure.
    pub async fn version(&self) -> Result<serde_json::Value, String> {
        let url = format!("http://127.0.0.1:{}/json/version", self.port);
        let response = tokio::time::timeout(HTTP_TIMEOUT, self.client.get(url).send())
            .await
            .map_err(|_| "timed out".to_owned())?
            .map_err(|error| short(&error.to_string()))?;
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status()));
        }
        let body = read_bounded_body(
            response,
            "the version answer is too large",
            "timed out reading the version",
        )
        .await?;
        serde_json::from_slice(&body).map_err(|_| "invalid version answer".to_owned())
    }
}

/// Reads an HTTP answer in bounded chunks so a huge body is refused before it
/// can be buffered past [`MAX_HTTP_BYTES`].
async fn read_bounded_body(
    mut response: reqwest::Response,
    too_large: &str,
    timed_out: &str,
) -> Result<Vec<u8>, String> {
    if let Some(length) = response.content_length()
        && length > MAX_HTTP_BYTES as u64
    {
        return Err(too_large.to_owned());
    }
    let deadline = tokio::time::Instant::now() + HTTP_TIMEOUT;
    let mut body = Vec::new();
    loop {
        let next = tokio::time::timeout_at(deadline, response.chunk()).await;
        let chunk = match next {
            Ok(Ok(Some(chunk))) => chunk,
            Ok(Ok(None)) => break,
            Ok(Err(error)) => return Err(short(&error.to_string())),
            Err(_) => return Err(timed_out.to_owned()),
        };
        if body.len().saturating_add(chunk.len()) > MAX_HTTP_BYTES {
            return Err(too_large.to_owned());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
