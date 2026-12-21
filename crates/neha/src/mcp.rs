//! Pure synchronous JSON-RPC 2.0 framing and annotation helpers shared across
//! Neha's stdio MCP transports (`neha-mcp` and `neha-computer`).
//!
//! This module contains zero I/O and zero runtime dependencies so `neha` stays
//! a pure domain crate. Transport-specific policies (sandboxing, cancellation
//! settlement, pagination limits, secret redaction, and media decoding) stay
//! with each transport crate.

use serde_json::{Map, Value, json};

/// JSON-RPC protocol version required on every MCP message.
pub const JSONRPC_VERSION: &str = "2.0";

/// Standard JSON-RPC 2.0 error code for an unsupported server-initiated method.
pub const METHOD_NOT_FOUND_CODE: i64 = -32601;

/// Fixed protocol message reported when a response id does not match the
/// active request.
pub const UNEXPECTED_ID_MESSAGE: &str = "the MCP server's answer did not match the request";

/// Builds one JSON-RPC 2.0 request object.
#[must_use]
pub fn request(id: u64, method: &str, params: Option<Value>) -> Value {
    let mut message = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "method": method,
    });
    if let Some(params) = params {
        message["params"] = params;
    }
    message
}

/// Builds one JSON-RPC 2.0 notification object (no `id`).
#[must_use]
pub fn notification(method: &str, params: Option<Value>) -> Value {
    let mut message = json!({
        "jsonrpc": JSONRPC_VERSION,
        "method": method,
    });
    if let Some(params) = params {
        message["params"] = params;
    }
    message
}

/// Encodes one JSON-RPC message as a single newline-terminated line.
///
/// # Errors
///
/// Returns the underlying `serde_json::Error` if the value cannot be serialized.
pub fn encode_line(message: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(message)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Builds the JSON-RPC 2.0 reply for a server-initiated request object.
///
/// Returns `None` for server notifications (objects without an `id`).
/// `ping` succeeds with `{}`; every other method receives JSON-RPC `-32601`
/// (`"method not found"`), preserving the server's original `id`.
#[must_use]
pub fn server_request_reply(object: &Map<String, Value>) -> Option<Value> {
    let request_id = object.get("id")?;
    if object.get("method").and_then(Value::as_str) == Some("ping") {
        Some(json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": request_id,
            "result": {},
        }))
    } else {
        Some(json!({
            "jsonrpc": JSONRPC_VERSION,
            "id": request_id,
            "error": {
                "code": METHOD_NOT_FOUND_CODE,
                "message": "method not found",
            },
        }))
    }
}

/// Framing error detected while classifying an incoming JSON-RPC line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The line is not valid JSON.
    NotJson,
    /// The parsed JSON value is not an object.
    NotObject,
    /// The response's `jsonrpc` field is missing or not `"2.0"`.
    WrongJsonRpcVersion,
    /// The response matches the expected id but carries neither `result` nor `error`.
    MissingResultAndError,
}

impl FrameError {
    /// Stable protocol-error wording shared by stdio transports.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NotJson => "the MCP server's answer is not JSON",
            Self::NotObject => "the MCP server's answer is not a JSON-RPC message",
            Self::WrongJsonRpcVersion => "the MCP server's answer names another JSON-RPC version",
            Self::MissingResultAndError => {
                "the MCP server's answer is neither a result nor an error"
            }
        }
    }
}

/// Classified JSON-RPC 2.0 frame received while waiting for `expected_id`.
#[derive(Clone, Debug, PartialEq)]
pub enum IncomingMessage {
    /// A server-initiated notification (no reply expected).
    ServerNotification,
    /// A server-initiated request paired with its JSON-RPC 2.0 reply payload.
    ServerRequest { reply: Value },
    /// A matching response carrying `result`.
    Result(Value),
    /// A matching response carrying `error` (with its extracted message text).
    Error { message: String },
    /// A JSON-RPC 2.0 response carrying a different id than `expected_id`.
    UnexpectedId { id: Option<u64> },
}

/// Parses and classifies one raw JSON-RPC line against `expected_id`.
///
/// # Errors
///
/// Returns [`FrameError`] when the line is not a valid JSON-RPC 2.0 object or
/// when a matching response has neither `result` nor `error`.
pub fn classify_frame(line: &[u8], expected_id: u64) -> Result<IncomingMessage, FrameError> {
    let value: Value = serde_json::from_slice(line).map_err(|_| FrameError::NotJson)?;
    let object = value.as_object().ok_or(FrameError::NotObject)?;
    if object.contains_key("method") {
        return Ok(match server_request_reply(object) {
            Some(reply) => IncomingMessage::ServerRequest { reply },
            None => IncomingMessage::ServerNotification,
        });
    }
    if object.get("jsonrpc") != Some(&Value::from(JSONRPC_VERSION)) {
        return Err(FrameError::WrongJsonRpcVersion);
    }
    if object.get("id") != Some(&Value::from(expected_id)) {
        return Ok(IncomingMessage::UnexpectedId {
            id: object.get("id").and_then(Value::as_u64),
        });
    }
    if let Some(error) = object.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the server reported an error")
            .to_owned();
        return Ok(IncomingMessage::Error { message });
    }
    if let Some(result) = object.get("result") {
        return Ok(IncomingMessage::Result(result.clone()));
    }
    Err(FrameError::MissingResultAndError)
}

/// Returned when an incoming line's payload exceeds a [`LineFrameBuffer`] cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineTooLarge {
    /// Maximum payload length (excluding `\n` and an optional trailing `\r`).
    pub max_bytes: usize,
}

/// Cancel-safe, bounded accumulator for newline-delimited JSON-RPC frames.
///
/// Bytes belonging to an incomplete line remain buffered inside this struct,
/// so dropping an async reader future (on timeout or cancellation) never loses
/// half a frame. At most one line's bytes are consumed per [`Self::feed`] call,
/// and `\r\n` / `\n` line endings are stripped consistently.
#[derive(Clone, Debug)]
pub struct LineFrameBuffer {
    pending: Vec<u8>,
    max_line_bytes: usize,
}

impl LineFrameBuffer {
    /// Creates an empty buffer capped at `max_line_bytes` payload bytes.
    #[must_use]
    pub const fn new(max_line_bytes: usize) -> Self {
        Self {
            pending: Vec::new(),
            max_line_bytes,
        }
    }

    /// Removes and returns the next buffered line without its trailing `\n` or
    /// `\r\n`, when a complete line is already queued.
    #[must_use]
    pub fn take_line(&mut self) -> Option<Vec<u8>> {
        let position = self.pending.iter().position(|byte| *byte == b'\n')?;
        let mut line: Vec<u8> = self.pending.drain(..=position).collect();
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        Some(line)
    }

    /// Appends bytes from an async buffer up to the first `\n`, returning how
    /// many bytes the caller should consume from its reader.
    ///
    /// # Errors
    ///
    /// Returns [`LineTooLarge`] as soon as the current line's payload would
    /// exceed `max_line_bytes`, without buffering oversized input.
    pub fn feed(&mut self, available: &[u8]) -> Result<usize, LineTooLarge> {
        if available.is_empty() || self.pending.contains(&b'\n') {
            return Ok(0);
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            let raw_len = self.pending.len().saturating_add(position);
            let ends_with_cr = if position > 0 {
                available[position - 1] == b'\r'
            } else {
                self.pending.last() == Some(&b'\r')
            };
            let payload_len = if ends_with_cr {
                raw_len.saturating_sub(1)
            } else {
                raw_len
            };
            if payload_len > self.max_line_bytes {
                return Err(LineTooLarge {
                    max_bytes: self.max_line_bytes,
                });
            }
            self.pending.extend_from_slice(&available[..=position]);
            return Ok(position + 1);
        }
        let new_len = self.pending.len().saturating_add(available.len());
        let pending_trailing_cr =
            new_len == self.max_line_bytes.saturating_add(1) && available.last() == Some(&b'\r');
        if new_len > self.max_line_bytes && !pending_trailing_cr {
            return Err(LineTooLarge {
                max_bytes: self.max_line_bytes,
            });
        }
        self.pending.extend_from_slice(available);
        Ok(available.len())
    }
}

/// MCP tool behavior hints extracted from a tool object's `annotations` field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolAnnotations {
    /// Declared `readOnlyHint` boolean, or `None` when absent/non-boolean.
    pub read_only_hint: Option<bool>,
    /// Declared `destructiveHint` boolean (only literal `true` sets this).
    pub destructive_hint: bool,
}

impl ToolAnnotations {
    /// Extracts [`ToolAnnotations`] from a JSON tool declaration object.
    #[must_use]
    pub fn from_tool_value(value: &Value) -> Self {
        let annotations = value.get("annotations").and_then(Value::as_object);
        Self {
            read_only_hint: annotations
                .and_then(|map| map.get("readOnlyHint"))
                .and_then(Value::as_bool),
            destructive_hint: annotations
                .and_then(|map| map.get("destructiveHint"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builders_and_server_request_dispatch_follow_jsonrpc_2() {
        assert_eq!(
            request(7, "tools/list", None),
            json!({"jsonrpc": "2.0", "id": 7, "method": "tools/list"})
        );
        assert_eq!(
            request(8, "tools/call", Some(json!({"name": "echo"}))),
            json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {"name": "echo"}})
        );
        assert_eq!(
            notification("notifications/initialized", None),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        );
        assert_eq!(
            notification("notifications/cancelled", Some(json!({"requestId": 3}))),
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 3}})
        );

        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","id":"srv-1","method":"ping"}"#, 1),
            Ok(IncomingMessage::ServerRequest {
                reply: json!({"jsonrpc": "2.0", "id": "srv-1", "result": {}}),
            })
        );
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","id":42,"method":"roots/list"}"#, 1),
            Ok(IncomingMessage::ServerRequest {
                reply: json!({
                    "jsonrpc": "2.0",
                    "id": 42,
                    "error": {"code": -32601, "message": "method not found"},
                }),
            })
        );
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","method":"notifications/progress"}"#, 1),
            Ok(IncomingMessage::ServerNotification)
        );
    }

    #[test]
    fn classify_frame_handles_responses_and_protocol_violations() {
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","id":5,"result":{"ok":true}}"#, 5),
            Ok(IncomingMessage::Result(json!({"ok": true})))
        );
        assert_eq!(
            classify_frame(
                br#"{"jsonrpc":"2.0","id":5,"error":{"code":-1,"message":"boom"}}"#,
                5
            ),
            Ok(IncomingMessage::Error {
                message: "boom".to_owned()
            })
        );
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","id":5,"error":{"code":-1}}"#, 5),
            Ok(IncomingMessage::Error {
                message: "the server reported an error".to_owned()
            })
        );
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","id":9,"result":{}}"#, 5),
            Ok(IncomingMessage::UnexpectedId { id: Some(9) })
        );
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","id":"5","result":{}}"#, 5),
            Ok(IncomingMessage::UnexpectedId { id: None })
        );
        assert_eq!(classify_frame(b"not json", 5), Err(FrameError::NotJson));
        assert_eq!(classify_frame(b"[1,2]", 5), Err(FrameError::NotObject));
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"1.0","id":5,"result":{}}"#, 5),
            Err(FrameError::WrongJsonRpcVersion)
        );
        assert_eq!(
            classify_frame(br#"{"jsonrpc":"2.0","id":5}"#, 5),
            Err(FrameError::MissingResultAndError)
        );
    }

    #[test]
    fn line_frame_buffer_enforces_cap_crlf_and_cancel_safety() {
        let mut buf = LineFrameBuffer::new(4);
        assert_eq!(buf.feed(b"ab"), Ok(2));
        assert_eq!(buf.take_line(), None);
        // Simulate resuming after a cancelled read with a split CRLF right at the cap.
        assert_eq!(buf.feed(b"cd\r"), Ok(3));
        assert_eq!(buf.take_line(), None);
        assert_eq!(buf.feed(b"\nnext\n"), Ok(1));
        assert_eq!(buf.take_line(), Some(b"abcd".to_vec()));
        // Consumes only up to the first newline, keeping the next line in the caller.
        assert_eq!(buf.feed(b"next\n"), Ok(5));
        assert_eq!(buf.take_line(), Some(b"next".to_vec()));

        // Oversized line fails without buffering.
        assert_eq!(buf.feed(b"12345\n"), Err(LineTooLarge { max_bytes: 4 }));
        assert_eq!(buf.feed(b"12345"), Err(LineTooLarge { max_bytes: 4 }));
    }

    #[test]
    fn tool_annotations_reads_only_literal_booleans() {
        assert_eq!(
            ToolAnnotations::from_tool_value(&json!({
                "name": "read",
                "annotations": {"readOnlyHint": true, "destructiveHint": false}
            })),
            ToolAnnotations {
                read_only_hint: Some(true),
                destructive_hint: false,
            }
        );
        assert_eq!(
            ToolAnnotations::from_tool_value(&json!({
                "name": "write",
                "annotations": {"readOnlyHint": "yes", "destructiveHint": true}
            })),
            ToolAnnotations {
                read_only_hint: None,
                destructive_hint: true,
            }
        );
        assert_eq!(
            ToolAnnotations::from_tool_value(&json!({"name": "plain", "annotations": []})),
            ToolAnnotations::default()
        );
    }
}
