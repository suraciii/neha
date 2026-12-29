//! JSON-RPC 2.0 exchange, handshake, paginated tool listing, cancellation
//! settlement, bounded line framing, and tool result parsing for
//! Computer-local MCP servers.

use std::collections::HashSet;
use std::io::Cursor;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use neha::mcp::{IncomingMessage, ToolAnnotations};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

use crate::channel::{McpContentBlock, McpToolInfo, McpToolResult, WirePicture};

#[cfg(test)]
use super::HostTestHooks;
use super::config::ServerConfig;
use super::redact::{MCP_OMITTED_TEXT, inherited_proxy_environment, redact_text_against};
use super::{CancelToken, RunningServer};

/// The most tools one server may expose to the Model.
pub const MAX_TOOLS: usize = 128;
/// The longest tool description kept from a server.
pub const MAX_TOOL_DESCRIPTION_BYTES: usize = 4 * 1024;
/// The largest tool input schema kept from a server.
pub const MAX_INPUT_SCHEMA_BYTES: usize = 64 * 1024;
/// The most text one tool result carries back to the Space.
pub const MAX_RESULT_TEXT_BYTES: usize = 256 * 1024;
/// The most inline images one tool result carries back to the Space.
pub const MAX_RESULT_IMAGES: usize = 4;
/// The largest single JSON-RPC line this client accepts from a server.
pub const MAX_RPC_LINE_BYTES: usize = 32 * 1024 * 1024;
/// The largest decoded image data this client accepts from a server.
pub(super) const MAX_IMAGE_DATA_BYTES: usize = 16 * 1024 * 1024;
/// The largest pixel edge this client will decode from a server image before
/// shrinking it to the shared JPEG picture bounds.
const MAX_SOURCE_IMAGE_EDGE: u32 = 8_192;
/// How long a cancelled or timed-out call waits for the server to settle its
/// pending request before the connection is treated as unusable.
#[cfg(test)]
const CANCEL_GRACE: Duration = Duration::from_millis(250);
/// How long a cancelled or timed-out call waits for the server to settle its
/// pending request before the connection is treated as unusable.
#[cfg(not(test))]
const CANCEL_GRACE: Duration = Duration::from_secs(3);
/// The MCP protocol revision this client offers in its handshake.
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
/// The MCP protocol revisions this client accepts from a server's handshake.
///
/// The client offers [`MCP_PROTOCOL_VERSION`]; a server may answer with an
/// older revision of the compatibility window or with a newer one it supports.
/// The window matches the Space's own MCP clients and also accepts the older
/// `2024-11-05` revision that older stdio servers still negotiate.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 4] =
    ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

/// Failure of one JSON-RPC exchange.
pub(super) enum RpcFailure {
    Cancelled { keep: bool },
    Timeout { keep: bool },
    Server(String),
    Protocol(String),
    Transport(String),
}

impl RpcFailure {
    pub(super) fn into_message(self) -> String {
        match self {
            Self::Cancelled { .. } => "the MCP call was cancelled".to_owned(),
            Self::Timeout { .. } => "the MCP server did not answer in time".to_owned(),
            Self::Server(message) | Self::Protocol(message) | Self::Transport(message) => message,
        }
    }

    /// Whether the server's line framing can no longer be trusted, so its
    /// process must be stopped before another request runs.
    pub(super) fn kills_server(&self) -> bool {
        !matches!(
            self,
            Self::Server(_) | Self::Cancelled { keep: true } | Self::Timeout { keep: true }
        )
    }
}

/// Remaining total startup budget shared by initialize and tool-list pages.
fn startup_remaining(running: &RunningServer) -> Result<Duration, RpcFailure> {
    let remaining = running
        .startup_deadline
        .saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(RpcFailure::Timeout { keep: false })
    } else {
        Ok(remaining)
    }
}

/// Performs the MCP `initialize` handshake and sends `notifications/initialized`.
pub(super) async fn handshake(
    running: &mut RunningServer,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: &HostTestHooks,
) -> Result<(), RpcFailure> {
    let params = json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {},
        "clientInfo": { "name": "neha-computer", "version": env!("CARGO_PKG_VERSION") },
    });
    let result = rpc(
        running,
        "initialize",
        Some(params),
        startup_remaining(running)?,
        cancel,
        shutdown,
        #[cfg(test)]
        hooks,
    )
    .await?;
    let negotiated = result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            RpcFailure::Protocol("the MCP server's handshake named no protocol version".to_owned())
        })?;
    if !SUPPORTED_PROTOCOL_VERSIONS.contains(&negotiated) {
        return Err(RpcFailure::Protocol(format!(
            "the MCP server speaks MCP protocol {negotiated:?}, which this Computer does not"
        )));
    }
    let initialized = neha::mcp::notification("notifications/initialized", None);
    write_message(
        &mut running.stdin,
        &initialized,
        cancel,
        shutdown,
        #[cfg(test)]
        Some(hooks),
    )
    .await?;
    running.last_used = Instant::now();
    Ok(())
}

/// Lists tool pages up to [`MAX_TOOLS`], rejecting repeated pagination cursors.
pub(super) async fn list_pages(
    running: &mut RunningServer,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: &HostTestHooks,
) -> Result<Vec<McpToolInfo>, RpcFailure> {
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen_cursors: HashSet<String> = HashSet::new();
    for _ in 0..16 {
        if stopped(cancel, shutdown) {
            return Err(RpcFailure::Cancelled { keep: false });
        }
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
        let result = rpc(
            running,
            "tools/list",
            Some(params),
            startup_remaining(running)?,
            cancel,
            shutdown,
            #[cfg(test)]
            hooks,
        )
        .await?;
        running.last_used = Instant::now();
        let page = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                RpcFailure::Protocol("the MCP server's tool list is not an array".to_owned())
            })?;
        for tool in page {
            if tools.len() >= MAX_TOOLS {
                break;
            }
            if let Some(parsed) = parse_tool(tool) {
                tools.push(parsed);
            }
        }
        let next = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(ToOwned::to_owned);
        if next.is_none() || tools.len() >= MAX_TOOLS {
            break;
        }
        let next = next.expect("nextCursor presence checked above");
        if !seen_cursors.insert(next.clone()) {
            return Err(RpcFailure::Protocol(
                "the MCP server repeated a page cursor".to_owned(),
            ));
        }
        cursor = Some(next);
    }
    Ok(tools)
}

/// Sends one JSON-RPC request and reads the answer that names its id.
async fn rpc(
    server: &mut RunningServer,
    method: &str,
    params: Option<Value>,
    timeout: Duration,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: &HostTestHooks,
) -> Result<Value, RpcFailure> {
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let id = server.next_id;
    server.next_id = server.next_id.saturating_add(1);
    let message = neha::mcp::request(id, method, params);
    let exchange = exchange(
        server,
        &message,
        id,
        cancel,
        shutdown,
        #[cfg(test)]
        hooks,
    );
    match tokio::time::timeout(timeout, exchange).await {
        Ok(result) => result,
        Err(_) => Err(RpcFailure::Timeout { keep: false }),
    }
}

async fn exchange(
    server: &mut RunningServer,
    message: &Value,
    id: u64,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: &HostTestHooks,
) -> Result<Value, RpcFailure> {
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    write_message(
        &mut server.stdin,
        message,
        cancel,
        shutdown,
        #[cfg(test)]
        Some(hooks),
    )
    .await?;
    wait_for_reply(
        server,
        id,
        cancel,
        shutdown,
        #[cfg(test)]
        hooks,
    )
    .await
}

/// Sends one `tools/call` request and keeps a stateful server alive when the
/// call times out or is cancelled.
///
/// Cancellation sends the standard MCP `notifications/cancelled` and probes
/// the stream with a fresh `ping`; a server that still answers keeps its
/// process and state such as a `cua_run_code` REPL. Only a stream that fails
/// the probe or framing is treated as a dirty connection and stopped.
pub(super) async fn rpc_call(
    server: &mut RunningServer,
    params: Value,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: &HostTestHooks,
) -> Result<Value, RpcFailure> {
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let id = server.next_id;
    server.next_id = server.next_id.saturating_add(1);
    let message = neha::mcp::request(id, "tools/call", Some(params));
    let start = Instant::now();
    // A cancel or timeout during the write may leave a partial frame on the
    // server's input; that connection must be killed, not settled.
    match tokio::time::timeout(
        server.call_timeout,
        write_message(
            &mut server.stdin,
            &message,
            cancel,
            shutdown,
            #[cfg(test)]
            Some(hooks),
        ),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(failure)) => return Err(failure),
        Err(_) => return Err(RpcFailure::Timeout { keep: false }),
    }
    let remaining = server.call_timeout.saturating_sub(start.elapsed());
    let outcome = tokio::time::timeout(
        remaining,
        wait_for_reply(
            server,
            id,
            cancel,
            shutdown,
            #[cfg(test)]
            hooks,
        ),
    )
    .await;
    let (failure, timed_out) = match outcome {
        Ok(Ok(result)) => return Ok(result),
        Ok(Err(failure)) => {
            let timed_out = matches!(failure, RpcFailure::Timeout { .. });
            let cancelled = matches!(failure, RpcFailure::Cancelled { .. });
            if !timed_out && !cancelled {
                return Err(failure);
            }
            (failure, timed_out)
        }
        Err(_) => (RpcFailure::Timeout { keep: false }, true),
    };
    if shutdown.is_cancelled() {
        return Err(failure);
    }
    let reason = if timed_out {
        "the Computer timed out the MCP call"
    } else {
        "the user cancelled the MCP call"
    };
    if settle_cancelled(
        server,
        id,
        reason,
        shutdown,
        #[cfg(test)]
        hooks,
    )
    .await
    {
        if timed_out {
            Err(RpcFailure::Timeout { keep: true })
        } else {
            Err(RpcFailure::Cancelled { keep: true })
        }
    } else {
        Err(failure)
    }
}

/// Sends `notifications/cancelled` and probes the server with a fresh `ping`.
///
/// MCP forbids answering a cancelled request, so waiting for the original id
/// would kill every spec-compliant stateful server. The `ping` proves the
/// stream is framed and the server alive; a late frame for the cancelled id
/// is recorded and dropped quietly by [`wait_for_reply`].
async fn settle_cancelled(
    server: &mut RunningServer,
    id: u64,
    reason: &str,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: &HostTestHooks,
) -> bool {
    // Record the id before the notification leaves: a server may race a late
    // response out before the ping answer arrives.
    if server.cancelled.len() >= 32 {
        server.cancelled.pop_front();
    }
    server.cancelled.push_back(id);
    let notification = neha::mcp::notification(
        "notifications/cancelled",
        Some(json!({"requestId": id, "reason": reason})),
    );
    let Ok(bytes) = neha::mcp::encode_line(&notification) else {
        return false;
    };
    let write = async {
        server.stdin.write_all(&bytes).await?;
        server.stdin.flush().await
    };
    if !matches!(
        tokio::time::timeout(Duration::from_secs(2), write).await,
        Ok(Ok(()))
    ) {
        return false;
    }
    if shutdown.is_cancelled() {
        return false;
    }
    // A fresh request id proves framing and liveness without waiting on the
    // cancelled request: Ok or a JSON-RPC error (such as MethodNotFound for a
    // server without `ping`) both mean the stream is intact.
    let ping_id = server.next_id;
    server.next_id = server.next_id.saturating_add(1);
    let ping = neha::mcp::request(ping_id, "ping", None);
    let Ok(bytes) = neha::mcp::encode_line(&ping) else {
        return false;
    };
    let write = async {
        server.stdin.write_all(&bytes).await?;
        server.stdin.flush().await
    };
    if !matches!(
        tokio::time::timeout(Duration::from_secs(2), write).await,
        Ok(Ok(()))
    ) {
        return false;
    }
    if shutdown.is_cancelled() {
        return false;
    }
    matches!(
        tokio::time::timeout(
            CANCEL_GRACE,
            wait_for_reply(
                server,
                ping_id,
                None,
                shutdown,
                #[cfg(test)]
                hooks,
            )
        )
        .await,
        Ok(Ok(_)) | Ok(Err(RpcFailure::Server(_)))
    )
}

async fn wait_for_reply(
    server: &mut RunningServer,
    id: u64,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: &HostTestHooks,
) -> Result<Value, RpcFailure> {
    loop {
        if stopped(cancel, shutdown) {
            return Err(RpcFailure::Cancelled { keep: false });
        }
        let line = read_line_or_cancel(server, cancel, shutdown).await?;
        if line.is_empty() {
            continue;
        }
        match neha::mcp::classify_frame(&line, id) {
            Ok(IncomingMessage::ServerNotification) => continue,
            Ok(IncomingMessage::ServerRequest { reply }) => {
                if stopped(cancel, shutdown) {
                    return Err(RpcFailure::Cancelled { keep: false });
                }
                write_message(
                    &mut server.stdin,
                    &reply,
                    cancel,
                    shutdown,
                    #[cfg(test)]
                    Some(hooks),
                )
                .await?;
                continue;
            }
            Ok(IncomingMessage::Result(result)) => return Ok(result),
            Ok(IncomingMessage::Error { message }) => {
                let prefix = "the MCP server reported an error: ";
                if prefix.len().saturating_add(message.len()) > MAX_RESULT_TEXT_BYTES {
                    return Err(RpcFailure::Server(MCP_OMITTED_TEXT.to_owned()));
                }
                return Err(RpcFailure::Server(format!("{prefix}{message}")));
            }
            Ok(IncomingMessage::UnexpectedId { id: frame_id }) => {
                // A late response to a request this client already cancelled must
                // not be judged as the wrong answer of the request waiting now.
                if let Some(frame_id) = frame_id
                    && let Some(position) =
                        server.cancelled.iter().position(|known| *known == frame_id)
                {
                    server.cancelled.remove(position);
                    continue;
                }
                return Err(RpcFailure::Protocol(
                    neha::mcp::UNEXPECTED_ID_MESSAGE.to_owned(),
                ));
            }
            Err(error) => return Err(RpcFailure::Protocol(error.message().to_owned())),
        }
    }
}

async fn read_line_or_cancel(
    server: &mut RunningServer,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
) -> Result<Vec<u8>, RpcFailure> {
    tokio::select! {
        biased;
        _ = wait_stopped(cancel, shutdown) => Err(RpcFailure::Cancelled { keep: false }),
        line = read_line(server) => line,
    }
}

pub(super) fn stopped(cancel: Option<&CancelToken>, shutdown: &CancelToken) -> bool {
    shutdown.is_cancelled() || cancel.is_some_and(CancelToken::is_cancelled)
}

/// The error text for a request that stopped because of shutdown or cancel.
pub(super) fn stop_message(cancel: Option<&CancelToken>, shutdown: &CancelToken) -> String {
    if shutdown.is_cancelled() {
        "this Computer is shutting down".to_owned()
    } else {
        let _ = cancel;
        "the MCP call was cancelled".to_owned()
    }
}

async fn wait_request_cancel(cancel: Option<&CancelToken>) {
    match cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

pub(super) async fn wait_stopped(cancel: Option<&CancelToken>, shutdown: &CancelToken) {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {}
        _ = wait_request_cancel(cancel) => {}
    }
}

pub(super) async fn write_message<W>(
    stdin: &mut W,
    message: &Value,
    cancel: Option<&CancelToken>,
    shutdown: &CancelToken,
    #[cfg(test)] hooks: Option<&HostTestHooks>,
) -> Result<(), RpcFailure>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let bytes = neha::mcp::encode_line(message)
        .map_err(|_| RpcFailure::Protocol("the MCP request could not be encoded".to_owned()))?;
    #[cfg(test)]
    if let Some(hooks) = hooks {
        hooks
            .wait_write(cancel.and_then(|token| token.request_id))
            .await;
    }
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let write = stdin.write_all(&bytes);
    tokio::pin!(write);
    tokio::select! {
        biased;
        _ = wait_stopped(cancel, shutdown) => return Err(RpcFailure::Cancelled { keep: false }),
        result = &mut write => result.map_err(|_| {
            RpcFailure::Transport("the MCP server closed its input".to_owned())
        })?,
    }
    if stopped(cancel, shutdown) {
        return Err(RpcFailure::Cancelled { keep: false });
    }
    let flush = stdin.flush();
    tokio::pin!(flush);
    tokio::select! {
        biased;
        _ = wait_stopped(cancel, shutdown) => return Err(RpcFailure::Cancelled { keep: false }),
        result = &mut flush => result.map_err(|_| {
            RpcFailure::Transport("the MCP server closed its input".to_owned())
        })?,
    }
    Ok(())
}

/// Reads one newline-terminated JSON-RPC message with a hard byte bound.
///
/// Bytes of an incomplete line stay in `server.line_buffer`, so dropping this
/// future (a call timeout or cancel) never loses part of a frame and a later
/// read continues exactly where this one stopped.
async fn read_line(server: &mut RunningServer) -> Result<Vec<u8>, RpcFailure> {
    loop {
        if let Some(line) = server.line_buffer.take_line() {
            return Ok(line);
        }
        let available = server.stdout.fill_buf().await.map_err(|error| {
            RpcFailure::Transport(format!("cannot read the MCP server's answer: {error}"))
        })?;
        if available.is_empty() {
            return Err(RpcFailure::Transport(
                "the MCP server closed its output".to_owned(),
            ));
        }
        let consumed = server.line_buffer.feed(available).map_err(|_| {
            RpcFailure::Protocol(
                "the MCP server's answer is larger than this Computer accepts".to_owned(),
            )
        })?;
        server.stdout.consume(consumed);
    }
}

/// Parses one `tools/list` entry into the bounded declaration the channel
/// sends.
pub(super) fn parse_tool(value: &Value) -> Option<McpToolInfo> {
    let name = value.get("name").and_then(Value::as_str)?;
    if name.is_empty() || name.len() > 256 || name.contains('\0') {
        return None;
    }
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let description = if description.len() > MAX_TOOL_DESCRIPTION_BYTES {
        MCP_OMITTED_TEXT.to_owned()
    } else {
        description.to_owned()
    };
    // A provider requires object-shaped function arguments; a malformed or
    // oversized schema would make every model request of the Run invalid, so
    // the tool is left out like the Space's own declaration check.
    let schema = match value.get("inputSchema") {
        None => json!({"type": "object", "properties": {}}),
        Some(schema)
            if schema.is_object()
                && schema.get("type").and_then(Value::as_str) == Some("object") =>
        {
            schema.clone()
        }
        Some(_) => return None,
    };
    if serde_json::to_vec(&schema)
        .map(|bytes| bytes.len() > MAX_INPUT_SCHEMA_BYTES)
        .unwrap_or(true)
    {
        return None;
    }
    let annotations = ToolAnnotations::from_tool_value(value);
    Some(McpToolInfo {
        name: name.to_owned(),
        description,
        input_schema: schema,
        read_only_hint: annotations.read_only_hint,
        destructive_hint: annotations.destructive_hint,
    })
}

/// Parses one `tools/call` result into text and inline pictures.
///
/// Server text is redacted, then bounded: text over the result limit is
/// truncated on a character boundary with a note naming the omitted bytes,
/// while decoded images in the same result are always kept. Truncating after
/// redaction cannot leak a prefix of a configured secret.
pub(super) async fn parse_call_result(
    config: &ServerConfig,
    result: &Value,
) -> Result<McpToolResult, String> {
    // Read inherited proxy variables once for the whole result: building the
    // full safe environment would augment PATH and walk toolchain directories
    // for every text block (up to 128 in one answer).
    let inherited_proxy = inherited_proxy_environment();
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let blocks = result
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut content = Vec::new();
    let mut text_bytes = 0_usize;
    let mut images = 0_usize;
    let push_text = |content: &mut Vec<McpContentBlock>, text_bytes: &mut usize, text: String| {
        if content.len() >= 128 {
            return;
        }
        let clean =
            neha::computer::sanitize_nul(redact_text_against(config, &text, &inherited_proxy));
        if clean.is_empty() {
            return;
        }
        let remaining = MAX_RESULT_TEXT_BYTES.saturating_sub(*text_bytes);
        if remaining == 0 {
            return;
        }
        let kept = if clean.len() <= remaining {
            clean
        } else {
            // Reserve room for the truncation note so the whole result stays
            // bounded; the note names how many bytes were omitted.
            let reserve = 64.min(remaining);
            let mut end = remaining.saturating_sub(reserve);
            while end > 0 && !clean.is_char_boundary(end) {
                end -= 1;
            }
            let omitted = clean.len() - end;
            let note = format!("\n[server text truncated: {omitted} bytes omitted]");
            let mut kept = clean[..end].to_owned();
            if kept.len().saturating_add(note.len()) <= remaining {
                kept.push_str(&note);
            }
            kept
        };
        *text_bytes += kept.len();
        if !kept.is_empty() {
            content.push(McpContentBlock::Text { text: kept });
        }
    };
    if blocks.is_empty() && !result.is_null() {
        let rendered = serde_json::to_string(result).unwrap_or_default();
        push_text(&mut content, &mut text_bytes, rendered);
    }
    for block in &blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                push_text(&mut content, &mut text_bytes, text.to_owned());
            }
            Some("image") => {
                if images >= MAX_RESULT_IMAGES {
                    push_text(
                        &mut content,
                        &mut text_bytes,
                        "[an image was omitted: too many images in one result]".to_owned(),
                    );
                    continue;
                }
                let data = block
                    .get("data")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                // Base64 decoding and JPEG re-encoding are CPU-bound; keep them
                // on the blocking pool instead of a Tokio worker.
                match tokio::task::spawn_blocking(move || image_block(&data)).await {
                    Ok(Ok(picture)) => {
                        images += 1;
                        content.push(McpContentBlock::Image { picture });
                    }
                    Ok(Err(reason)) => push_text(
                        &mut content,
                        &mut text_bytes,
                        format!("[an image from the MCP server could not be used: {reason}]"),
                    ),
                    Err(error) => push_text(
                        &mut content,
                        &mut text_bytes,
                        format!(
                            "[an image from the MCP server could not be used: the image decoder did not finish: {error}]"
                        ),
                    ),
                }
            }
            Some(kind) => {
                let rendered = serde_json::to_string(block).unwrap_or_default();
                push_text(
                    &mut content,
                    &mut text_bytes,
                    format!("[{kind} content] {rendered}"),
                );
            }
            None => {
                let rendered = serde_json::to_string(block).unwrap_or_default();
                push_text(&mut content, &mut text_bytes, rendered);
            }
        }
    }
    Ok(McpToolResult { content, is_error })
}

/// Converts one base64 image block into a bounded JPEG [`WirePicture`].
fn image_block(data: &str) -> Result<WirePicture, String> {
    let compact: String = data
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    // Base64 expands the decoded bytes by 4/3; compare the encoded text with
    // the expanded bound first, then check the decoded size.
    if image_data_too_large(compact.len()) {
        return Err("the image is too large".to_owned());
    }
    let bytes = BASE64_STANDARD
        .decode(compact.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(compact.as_bytes()))
        .map_err(|_| "the image data is not base64".to_owned())?;
    if image_bytes_too_large(bytes.len()) {
        return Err("the image is too large".to_owned());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| "the image format is not recognised".to_owned())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_IMAGE_EDGE);
    limits.max_image_height = Some(MAX_SOURCE_IMAGE_EDGE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|_| "the image could not be decoded".to_owned())?;
    let rgb = decoded.to_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    let picture = crate::picture::encode_picture_owned(rgb.into_raw(), width, height)
        .map_err(|_| "the image could not be encoded within the picture bounds".to_owned())?;
    Ok(WirePicture {
        media_type: crate::picture::MEDIA_TYPE.to_owned(),
        bytes: URL_SAFE_NO_PAD.encode(&picture.bytes),
        width: picture.width,
        height: picture.height,
        display_width: picture.display_width,
        display_height: picture.display_height,
    })
}

/// Whether a base64 image's encoded length exceeds the decoded size limit.
///
/// A base64 string is 4/3 its decoded length (rounded up in groups of 4), so
/// the old comparison against the decoded limit refused valid images above
/// 12 MiB. The decoded bytes are checked again after decoding.
pub(super) fn image_data_too_large(encoded_len: usize) -> bool {
    encoded_len > MAX_IMAGE_DATA_BYTES.div_ceil(3) * 4
}

/// Whether the decoded image bytes exceed the 16 MiB limit.
pub(super) fn image_bytes_too_large(decoded_len: usize) -> bool {
    decoded_len > MAX_IMAGE_DATA_BYTES
}
