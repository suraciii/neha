//! Deterministic fake DSH helper streams for unit tests.
//!
//! The fake helper accepts Unix socket connections, performs the same
//! `hello`/`ready` handshake, and answers each JSONL request through a test
//! handler. It records every request so tests can assert the exact native
//! parameters.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::connection::{JsonConnection, SharedConnection};
use super::protocol::ClientConfig;

type Handler = dyn Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync;

/// Deterministic barrier holding `screenshot` replies in [`FakeHelper`] until
/// the test releases them.
#[derive(Clone)]
pub(crate) struct ScreenshotGate {
    release: Arc<Notify>,
    sent: Arc<Notify>,
}

impl ScreenshotGate {
    fn new() -> Self {
        Self {
            release: Arc::new(Notify::new()),
            sent: Arc::new(Notify::new()),
        }
    }

    /// Releases one held `screenshot` reply and waits until it has been written
    /// and flushed to the helper socket.
    pub(crate) async fn release_and_wait_sent(&self) {
        self.release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), self.sent.notified())
            .await
            .expect("timed out waiting for fake helper to flush held screenshot reply");
    }
}

/// One running fake helper accepting connections on a temp Unix socket.
pub(crate) struct FakeHelper {
    path: PathBuf,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
    accept: JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl FakeHelper {
    /// Starts a helper answering each request with `handler`.
    pub(crate) async fn start<F>(handler: F) -> Self
    where
        F: Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static,
    {
        Self::start_inner(handler, None).await
    }

    /// Starts a helper whose `screenshot` replies wait on a deterministic gate
    /// until the caller releases them.
    ///
    /// The gate lives in the fake transport, not in production behavior, so a
    /// preview timeout test exercises the real request deadline and late-reply
    /// skipping without racing wall-clock timers.
    pub(crate) async fn start_with_screenshot_gate<F>(handler: F) -> (Self, ScreenshotGate)
    where
        F: Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static,
    {
        let gate = ScreenshotGate::new();
        let helper = Self::start_inner(handler, Some(gate.clone())).await;
        (helper, gate)
    }

    async fn start_inner<F>(handler: F, screenshot_gate: Option<ScreenshotGate>) -> Self
    where
        F: Fn(&str, &Value) -> Result<Value, (String, String)> + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handler: Arc<Handler> = Arc::new(handler);
        let accept = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let recorded = Arc::clone(&recorded);
                let handler = Arc::clone(&handler);
                let screenshot_gate = screenshot_gate.clone();
                tokio::spawn(async move {
                    let _ = serve_connection(stream, handler, recorded, screenshot_gate).await;
                });
            }
        });
        Self {
            path,
            _dir: dir,
            requests,
            accept,
        }
    }

    /// Opens one handshaken client connection to this fake helper.
    pub(crate) async fn connect(&self) -> SharedConnection<UnixStream> {
        let stream = UnixStream::connect(&self.path).await.unwrap();
        let (connection, _) =
            JsonConnection::handshake(stream, "testkey", &ClientConfig::platform(), None)
                .await
                .expect("fake helper handshake");
        SharedConnection::new(connection)
    }

    /// Returns every request this helper received, in order.
    pub(crate) fn requests(&self) -> Vec<(String, Value)> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for FakeHelper {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

async fn serve_connection(
    stream: UnixStream,
    handler: Arc<Handler>,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
    screenshot_gate: Option<ScreenshotGate>,
) -> std::io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let hello: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
    assert_eq!(hello["type"], "hello");
    writer
        .write_all(
            b"{\"type\":\"ready\",\"protocol\":1,\"runtimeKey\":\"testkey\",\"pid\":7,\"instanceId\":\"fake-instance\"}\n",
        )
        .await?;
    writer.flush().await?;
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let request: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
        let Some(id) = request.get("id").and_then(Value::as_str) else {
            continue;
        };
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        requests
            .lock()
            .unwrap()
            .push((method.clone(), params.clone()));
        let frame = match handler(&method, &params) {
            Ok(result) => json!({"id": id, "result": result}),
            Err((code, message)) => json!({"id": id, "error": {"code": code, "message": message}}),
        };
        if method == "screenshot"
            && let Some(gate) = &screenshot_gate
        {
            gate.release.notified().await;
        }
        let write_result = async {
            writer.write_all(format!("{}\n", frame).as_bytes()).await?;
            writer.flush().await
        }
        .await;
        if method == "screenshot"
            && let Some(gate) = &screenshot_gate
        {
            gate.sent.notify_one();
        }
        write_result?;
    }
}
