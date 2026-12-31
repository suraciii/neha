//! JSON-lines connection to one native helper connection.
//!
//! The helper accepts one in-flight request per connection. This module owns
//! the newline framing, bounded handshake, response validation, diagnostic
//! filtering, and the per-connection serial queue. Transport failures are
//! fatal and drop the connection so a stale reply can never answer a later
//! request.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Mutex;

use super::protocol::{
    ClientConfig, MAX_HANDSHAKE_BYTES, NativeError, ReadyFrame, handshake_refusal,
    parse_connection_ready,
};

/// Bounded queue of timed-out best-effort request ids whose late replies are
/// skipped rather than terminating the helper connection.
const MAX_CANCELLED_IDS: usize = 16;

/// One framed JSONL connection over a byte stream.
pub(crate) struct JsonConnection<S: AsyncRead + AsyncWrite + Unpin> {
    reader: tokio::io::ReadHalf<S>,
    writer: tokio::io::WriteHalf<S>,
    pending: Vec<u8>,
    next_id: u64,
    cancelled_ids: VecDeque<String>,
    max_request_bytes: usize,
    max_response_bytes: usize,
}

impl<S: AsyncRead + AsyncWrite + Unpin> JsonConnection<S> {
    fn new(stream: S, config: &ClientConfig) -> Self {
        let (reader, writer) = tokio::io::split(stream);
        Self {
            reader,
            writer,
            pending: Vec::new(),
            next_id: 1,
            cancelled_ids: VecDeque::new(),
            max_request_bytes: config.max_request_bytes,
            max_response_bytes: config.max_response_bytes,
        }
    }

    fn record_cancelled_id(&mut self, id: String) {
        if self.cancelled_ids.len() >= MAX_CANCELLED_IDS {
            self.cancelled_ids.pop_front();
        }
        self.cancelled_ids.push_back(id);
    }

    fn take_cancelled_id(&mut self, id: &str) -> bool {
        if let Some(position) = self
            .cancelled_ids
            .iter()
            .position(|cancelled| cancelled == id)
        {
            self.cancelled_ids.remove(position);
            true
        } else {
            false
        }
    }

    /// Sends one handshake `hello` and reads the helper's `ready` frame.
    pub(crate) async fn handshake(
        stream: S,
        runtime_key: &str,
        config: &ClientConfig,
        expected_instance: Option<&str>,
    ) -> Result<(Self, ReadyFrame), NativeError> {
        let mut connection = Self::new(stream, config);
        let hello = json!({
            "type": "hello",
            "protocol": 1,
            "runtimeKey": runtime_key,
            "config": config.hello_config(),
        });
        let encoded = serde_json::to_vec(&hello)
            .map_err(|error| NativeError::fatal("NATIVE_PROTOCOL", error.to_string()))?;
        if encoded.len() + 1 > MAX_HANDSHAKE_BYTES {
            return Err(NativeError::fatal(
                "NATIVE_REQUEST_LIMIT",
                "the native hello exceeded its handshake byte limit",
            ));
        }
        let timeout_ms = config.timeout_ms;
        let handshake = async {
            connection.write_all(&encoded).await.map_err(|error| {
                NativeError::fatal(
                    "NATIVE_IO",
                    format!("writing the native handshake failed: {error}"),
                )
            })?;
            let frame = connection
                .read_frame(MAX_HANDSHAKE_BYTES, "NATIVE_PROTOCOL")
                .await?;
            if let Some(refusal) = handshake_refusal(&frame) {
                return Err(refusal);
            }
            let ready = parse_connection_ready(&frame, runtime_key, expected_instance)?;
            Ok((connection, ready))
        };
        match tokio::time::timeout(Duration::from_millis(timeout_ms), handshake).await {
            Ok(result) => result,
            Err(_) => Err(NativeError::fatal(
                "NATIVE_TIMEOUT",
                format!(
                    "the native helper handshake exceeded {timeout_ms}ms; restart the helper and try again"
                ),
            )),
        }
    }

    async fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.writer.write_all(bytes).await?;
        self.writer.write_all(b"\n").await?;
        self.writer.flush().await
    }

    /// Reads one newline-terminated JSON frame without allocating past
    /// `limit` bytes.
    async fn read_frame(
        &mut self,
        limit: usize,
        limit_code: &'static str,
    ) -> Result<Value, NativeError> {
        loop {
            if let Some(position) = self.pending.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.pending.drain(..=position).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return serde_json::from_slice(&line).map_err(|_| {
                    NativeError::fatal(
                        "NATIVE_PROTOCOL",
                        "the native helper returned a malformed frame",
                    )
                });
            }
            if self.pending.len() > limit {
                return Err(NativeError::fatal(
                    limit_code,
                    "the native helper response exceeded its byte limit",
                ));
            }
            let mut buffer = [0_u8; 8192];
            let read = self.reader.read(&mut buffer).await.map_err(|error| {
                NativeError::fatal(
                    "NATIVE_IO",
                    format!("reading from the native helper failed: {error}"),
                )
            })?;
            if read == 0 {
                return Err(NativeError::fatal(
                    "NATIVE_EOF",
                    "the native helper closed the connection; acquire fresh handles with app_windows",
                ));
            }
            self.pending.extend_from_slice(&buffer[..read]);
            if self.pending.len() > limit {
                return Err(NativeError::fatal(
                    limit_code,
                    "the native helper response exceeded its byte limit",
                ));
            }
        }
    }

    /// Sends one operation request and waits for its matching reply.
    ///
    /// `diagnostic` frames are read and ignored (never logged with content).
    /// A helper refusal keeps the connection; the caller marks a returned
    /// fatal error as the end of this connection.
    pub(crate) async fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, NativeError> {
        self.request_inner(method, params, timeout_ms, false).await
    }

    /// Sends a best-effort request whose timeout cancels the request without
    /// breaking the connection or invalidating live helper handles.
    pub(crate) async fn request_best_effort(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, NativeError> {
        self.request_inner(method, params, timeout_ms, true).await
    }

    async fn request_inner(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
        best_effort: bool,
    ) -> Result<Value, NativeError> {
        let id = format!("r{}", self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        let frame = json!({"id": id, "method": method, "params": params});
        let encoded = serde_json::to_vec(&frame)
            .map_err(|error| NativeError::fatal("NATIVE_PROTOCOL", error.to_string()))?;
        if encoded.len() + 1 > self.max_request_bytes {
            return Err(NativeError::fatal(
                "NATIVE_REQUEST_LIMIT",
                format!("the {method} request exceeded the configured byte limit"),
            ));
        }
        match tokio::time::timeout(Duration::from_millis(timeout_ms), self.write_all(&encoded))
            .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                return Err(NativeError::fatal(
                    "NATIVE_IO",
                    format!("writing the native request failed: {error}"),
                ));
            }
            Err(_) => {
                return Err(NativeError::fatal(
                    "NATIVE_TIMEOUT",
                    format!(
                        "writing the native {method} request exceeded {timeout_ms}ms; observe fresh state before retrying input"
                    ),
                ));
            }
        }
        let max_response = self.max_response_bytes;
        let wait = tokio::time::timeout(Duration::from_millis(timeout_ms), async {
            loop {
                let value = self
                    .read_frame(max_response.saturating_add(1024), "NATIVE_RESPONSE_LIMIT")
                    .await?;
                let Some(object) = value.as_object() else {
                    return Err(NativeError::fatal(
                        "NATIVE_PROTOCOL",
                        "the native helper returned a non-object frame",
                    ));
                };
                match object.get("type").and_then(Value::as_str) {
                    // `diagnostic` frames carry timing metadata only; never
                    // log their whole value, text, or pixels.
                    Some("diagnostic") => {
                        tracing::debug!(
                            target: "neha::computer::dsh_cua",
                            method,
                            stage = object.get("stage").and_then(|value| value.as_str()).unwrap_or(""),
                            "native helper diagnostic"
                        );
                        continue;
                    }
                    Some("error") => {
                        return Err(NativeError::fatal(
                            object
                                .get("code")
                                .and_then(Value::as_str)
                                .unwrap_or("NATIVE_PROTOCOL"),
                            object
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("the native helper rejected the request"),
                        ));
                    }
                    _ => {}
                }
                let reply_id = object.get("id").and_then(Value::as_str);
                if reply_id != Some(id.as_str()) {
                    if let Some(late_id) = reply_id
                        && self.take_cancelled_id(late_id)
                    {
                        continue;
                    }
                    return Err(NativeError::fatal(
                        "NATIVE_PROTOCOL",
                        "the native helper reply has no matching request id",
                    ));
                }
                if let Some(error) = object.get("error") {
                    let code = error
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("NATIVE_ERROR");
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("the native helper refused the operation");
                    return Err(NativeError::refused(code, message));
                }
                if let Some(result) = object.get("result") {
                    return Ok(result.clone());
                }
                return Err(NativeError::fatal(
                    "NATIVE_PROTOCOL",
                    "the native helper reply carried neither result nor error",
                ));
            }
        })
        .await;
        match wait {
            Ok(result) => result,
            Err(_) if best_effort => {
                // Record the timed-out request id so its late reply is skipped
                // on the next request without closing the helper session or
                // sending an unsupported frame.
                self.record_cancelled_id(id);
                Err(NativeError::refused(
                    "PREVIEW_TIMEOUT",
                    format!("the native {method} preview exceeded {timeout_ms}ms"),
                ))
            }
            Err(_) => Err(NativeError::fatal(
                "NATIVE_TIMEOUT",
                format!(
                    "the native {method} operation exceeded {timeout_ms}ms; observe fresh state before retrying input"
                ),
            )),
        }
    }

    /// Sends the Windows cleanup close frame and waits for the acknowledgement.
    #[cfg(windows)]
    pub(crate) async fn close_with_ack(&mut self, grace_ms: u64) -> Result<(), NativeError> {
        let wait = tokio::time::timeout(Duration::from_millis(grace_ms), async {
            self.write_all(br#"{"type":"close"}"#)
                .await
                .map_err(|error| {
                    NativeError::fatal(
                        "NATIVE_CLEANUP",
                        format!("sending the Windows close frame failed: {error}"),
                    )
                })?;
            loop {
                let frame = self
                    .read_frame(
                        self.max_response_bytes.saturating_add(1024),
                        "NATIVE_RESPONSE_LIMIT",
                    )
                    .await?;
                if frame.get("type").and_then(Value::as_str) == Some("closed") {
                    return Ok(());
                }
                // A late reply to an earlier request may precede the ack.
                if frame.get("id").is_some()
                    || frame.get("type").and_then(Value::as_str) == Some("diagnostic")
                {
                    continue;
                }
                return Err(NativeError::fatal(
                    "NATIVE_PROTOCOL",
                    "the Windows helper returned an unexpected cleanup reply",
                ));
            }
        })
        .await;
        match wait {
            Ok(result) => result,
            Err(_) => Err(NativeError::fatal(
                "NATIVE_CLEANUP",
                "the Windows helper did not acknowledge cleanup in time; inspect the desktop for stuck keys or buttons",
            )),
        }
    }
}

/// A connection that survives a dropped caller future.
///
/// Each request runs in its own task while holding the per-connection mutex,
/// so dropping the caller's await leaves the connection's framing consistent
/// for the next request. A fatal failure drops the inner connection, and
/// every later request fails with `NATIVE_CLOSED` until `app_windows` opens a
/// fresh connection.
pub(crate) struct SharedConnection<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> {
    inner: Arc<Mutex<Option<JsonConnection<S>>>>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> Clone for SharedConnection<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> SharedConnection<S> {
    pub(crate) fn new(connection: JsonConnection<S>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(connection))),
        }
    }

    /// Runs one request serially on this connection.
    pub(crate) async fn request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, NativeError> {
        self.request_with_mode(method, params, timeout_ms, false)
            .await
    }

    /// Runs a best-effort request serially on this connection without dropping
    /// the connection on a timeout.
    pub(crate) async fn request_best_effort(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, NativeError> {
        self.request_with_mode(method, params, timeout_ms, true)
            .await
    }

    async fn request_with_mode(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
        best_effort: bool,
    ) -> Result<Value, NativeError> {
        let inner = Arc::clone(&self.inner);
        let method = method.to_owned();
        let task = tokio::spawn(async move {
            let mut guard = inner.lock().await;
            let Some(connection) = guard.as_mut() else {
                return Err(NativeError::fatal(
                    "NATIVE_CLOSED",
                    "the native connection closed; call app_windows again",
                ));
            };
            let result = if best_effort {
                connection
                    .request_best_effort(&method, params, timeout_ms)
                    .await
            } else {
                connection.request(&method, params, timeout_ms).await
            };
            if let Err(error) = &result
                && error.fatal
            {
                *guard = None;
            }
            result
        });
        match task.await {
            Ok(result) => result,
            Err(error) => Err(NativeError::fatal(
                "NATIVE_IO",
                format!("the native request task did not finish: {error}"),
            )),
        }
    }

    /// Whether the underlying connection is still open.
    #[cfg(test)]
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) async fn is_open(&self) -> bool {
        self.inner.lock().await.is_some()
    }

    /// Whether two handles refer to the same underlying connection.
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Closes the connection, sending the Windows cleanup handshake when asked.
    #[allow(clippy::unused_async)]
    pub(crate) async fn close(&self, _grace_ms: u64) -> Result<(), NativeError> {
        let connection = self.inner.lock().await.take();
        #[cfg(windows)]
        if let Some(mut connection) = connection {
            return connection.close_with_ack(_grace_ms).await;
        }
        #[cfg(not(windows))]
        let _ = connection;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::screen_backend::dsh_cua::protocol::ClientConfig;
    use std::time::Duration;
    use tokio::net::{UnixListener, UnixStream};

    async fn fake_helper(listener: UnixListener, script: &'static str) {
        let (stream, _) = listener.accept().await.unwrap();
        let (reader, mut writer) = stream.into_split();
        let mut reader = tokio::io::BufReader::new(reader);
        let mut line = String::new();
        use tokio::io::AsyncBufReadExt as _;
        reader.read_line(&mut line).await.unwrap();
        let hello: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["protocol"], 1);
        assert_eq!(hello["runtimeKey"], "key");
        assert!(hello["config"]["inputGap"]["show"]["quietForMs"].is_number());
        writer
            .write_all(
                br#"{"type":"ready","protocol":1,"runtimeKey":"key","pid":9,"instanceId":"inst"}"#,
            )
            .await
            .unwrap();
        writer.write_all(b"\n").await.unwrap();
        writer.flush().await.unwrap();
        loop {
            line.clear();
            let read = reader.read_line(&mut line).await.unwrap();
            if read == 0 {
                return;
            }
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            let id = request["id"].as_str().unwrap().to_owned();
            match script {
                "error" => {
                    writer
                        .write_all(
                            format!(
                                "{{\"id\":\"{id}\",\"error\":{{\"code\":\"STALE_SNAPSHOT\",\"message\":\"read fresh state\"}}}}\n"
                            )
                            .as_bytes(),
                        )
                        .await
                        .unwrap();
                }
                "diagnostic" => {
                    writer
                        .write_all(
                            format!(
                                "{{\"type\":\"diagnostic\",\"requestId\":\"{id}\",\"stage\":\"host.reply\",\"elapsedMs\":1}}\n{{\"id\":\"{id}\",\"result\":{{\"ok\":true}}}}\n"
                            )
                            .as_bytes(),
                        )
                        .await
                        .unwrap();
                }
                "echo" => {
                    let result = json!({"method": request["method"], "params": request["params"]});
                    writer
                        .write_all(format!("{{\"id\":\"{id}\",\"result\":{result}}}\n").as_bytes())
                        .await
                        .unwrap();
                }
                "close" => {
                    writer
                        .write_all(format!("{{\"id\":\"{id}\",\"result\":true}}\n").as_bytes())
                        .await
                        .unwrap();
                }
                _ => return,
            }
            writer.flush().await.unwrap();
        }
    }

    async fn connect(script: &'static str) -> (JsonConnection<UnixStream>, Value) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(fake_helper(listener, script));
        let stream = UnixStream::connect(&path).await.unwrap();
        let config = ClientConfig::platform();
        let (connection, ready) = JsonConnection::handshake(stream, "key", &config, None)
            .await
            .expect("handshake");
        assert_eq!(ready.instance_id, "inst");
        let _server = server;
        (connection, serde_json::json!({}))
    }

    #[tokio::test]
    async fn a_request_round_trips_and_diagnostics_are_ignored() {
        let (mut connection, _) = connect("diagnostic").await;
        let result = connection
            .request("getCapabilities", json!({}), 1000)
            .await
            .unwrap();
        assert_eq!(result, json!({"ok": true}));
    }

    #[tokio::test]
    async fn a_helper_refusal_keeps_the_connection_usable() {
        let (mut connection, _) = connect("error").await;
        let error = connection
            .request("click", json!({}), 1000)
            .await
            .unwrap_err();
        assert_eq!(error.code, "STALE_SNAPSHOT");
        assert!(!error.fatal);
        // A helper refusal leaves the same connection usable for the next
        // request; the fake server keeps answering.
        let error = connection
            .request("click", json!({}), 1000)
            .await
            .unwrap_err();
        assert_eq!(error.code, "STALE_SNAPSHOT");
    }

    #[tokio::test]
    async fn shared_requests_serialize_and_a_timeout_is_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut stream, &mut buffer)
                .await
                .unwrap();
            let hello: Value =
                serde_json::from_slice(buffer[..read].split(|b| *b == b'\n').next().unwrap())
                    .unwrap();
            assert_eq!(hello["type"], "hello");
            tokio::io::AsyncWriteExt::write_all(
                &mut stream,
                b"{\"type\":\"ready\",\"protocol\":1,\"runtimeKey\":\"key\",\"instanceId\":\"i\"}\n",
            )
            .await
            .unwrap();
            // Never answer the first request: the client times out and
            // marks the connection closed.
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let stream = UnixStream::connect(&path).await.unwrap();
        let config = ClientConfig::platform();
        let (connection, _) = JsonConnection::handshake(stream, "key", &config, None)
            .await
            .unwrap();
        let shared = SharedConnection::new(connection);
        let error = shared.request("listApps", json!({}), 20).await.unwrap_err();
        assert_eq!(error.code, "NATIVE_TIMEOUT");
        assert!(error.fatal);
        assert!(!shared.is_open().await);
        let closed = shared.request("listApps", json!({}), 20).await.unwrap_err();
        assert_eq!(closed.code, "NATIVE_CLOSED");
        server.abort();
    }

    #[tokio::test]
    async fn a_helper_that_never_answers_the_handshake_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silent.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let stream = UnixStream::connect(&path).await.unwrap();
        let mut config = ClientConfig::platform();
        config.timeout_ms = 30;
        let error = match JsonConnection::handshake(stream, "key", &config, None).await {
            Err(error) => error,
            Ok(_) => panic!("a silent helper cannot complete the handshake"),
        };
        assert_eq!(error.code, "NATIVE_TIMEOUT");
        assert!(error.fatal);
        assert!(error.message.contains("handshake"), "{}", error.message);
        server.abort();
    }
}
