//! Shared WebSocket client helpers for `neha-space/tests/it`.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::seq::Seq;
use neha::surface::{ClientFrame, CommandCall, PROTOCOL_VERSION, ServerFrame};
use neha_space::Running;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub(crate) type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Client WebSocket carrying optional instance-scoped Space event/link buses
/// for deterministic integration-test waits.
pub(crate) struct Socket {
    stream: WsStream,
    events: Option<broadcast::Sender<Arc<neha::record::Event>>>,
    links: Option<broadcast::Sender<Id>>,
}

impl Socket {
    pub(crate) fn from_stream(stream: WsStream) -> Self {
        Self {
            stream,
            events: None,
            links: None,
        }
    }

    pub(crate) fn with_running(mut self, running: &Running) -> Self {
        self.events = Some(running.events_sender_for_test());
        self.links = Some(running.links_sender_for_test());
        self
    }

    pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<Arc<neha::record::Event>> {
        self.events
            .as_ref()
            .expect("Socket opened against a Running Space carries an events bus")
            .subscribe()
    }

    pub(crate) fn subscribe_links(&self) -> broadcast::Receiver<Id> {
        self.links
            .as_ref()
            .expect("Socket opened against a Running Space carries a links bus")
            .subscribe()
    }
}

impl From<WsStream> for Socket {
    fn from(stream: WsStream) -> Self {
        Self::from_stream(stream)
    }
}

impl Deref for Socket {
    type Target = WsStream;

    fn deref(&self) -> &Self::Target {
        &self.stream
    }
}

impl DerefMut for Socket {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.stream
    }
}

/// Reads the next decoded server frame.
///
/// With a timeout the test fails when no frame arrives in time; without one
/// it waits for the connection to answer, as the protocol suites expect.
pub(crate) async fn next_frame(socket: &mut WsStream, timeout: Option<Duration>) -> ServerFrame {
    loop {
        let message = match timeout {
            Some(timeout) => tokio::time::timeout(timeout, socket.next())
                .await
                .unwrap_or_else(|_| panic!("no frame within {timeout:?}"))
                .unwrap()
                .unwrap(),
            None => socket.next().await.unwrap().unwrap(),
        };
        let Message::Text(text) = message else {
            continue;
        };
        return serde_json::from_str(text.as_str()).unwrap();
    }
}

/// Opens an authenticated socket without greeting the Space, as a client that
/// connected and then stalled does.
pub(crate) async fn open_silent_socket(running: &Running, token: &str) -> Socket {
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    Socket::from_stream(socket).with_running(running)
}

/// Opens an authenticated socket against a Space base URL (`http://...`,
/// `ws://...`, or `host:port`), performs the `Hello` handshake, and consumes
/// the server's `Hello` frame.
pub(crate) async fn open_socket_at(
    endpoint: &str,
    token: &str,
    capabilities: &[&str],
    time_zone: Option<&str>,
    timeout: Option<Duration>,
) -> Socket {
    let ws_base = if let Some(rest) = endpoint.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if endpoint.starts_with("ws://") {
        endpoint.to_owned()
    } else {
        format!("ws://{endpoint}")
    };
    let mut request = format!("{ws_base}/api/socket")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let mut socket = Socket::from_stream(socket);
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: capabilities
                    .iter()
                    .map(|capability| (*capability).to_owned())
                    .collect(),
                time_zone: time_zone.map(str::to_owned),
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _hello = next_frame(&mut socket, timeout).await;
    socket
}

/// Opens a socket against `running` with explicit capabilities and time zone.
pub(crate) async fn open_socket_with_zone(
    running: &Running,
    token: &str,
    capabilities: &[&str],
    time_zone: Option<&str>,
) -> Socket {
    open_socket_at(
        &running.addr.to_string(),
        token,
        capabilities,
        time_zone,
        None,
    )
    .await
    .with_running(running)
}

/// Opens a socket against `running` with explicit capabilities.
pub(crate) async fn open_socket_with(
    running: &Running,
    token: &str,
    capabilities: &[&str],
) -> Socket {
    open_socket_with_zone(running, token, capabilities, None).await
}

/// Opens a socket against `running` declaring `MESSAGE_FILES_CAPABILITY`.
pub(crate) async fn open_socket_with_files(running: &Running, token: &str) -> Socket {
    open_socket_with(running, token, &[neha::surface::MESSAGE_FILES_CAPABILITY]).await
}

/// Sends one command and returns the raw wire `Confirmed` result alongside the
/// optional committed sequence number, without transforming `MessageSend`.
pub(crate) async fn try_command_raw(
    socket: &mut WsStream,
    id: Id,
    command: CommandCall,
    timeout: Option<Duration>,
) -> Result<(Option<Seq>, Value), (ErrorCode, String)> {
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command { id, command })
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
    let mut committed = None;
    loop {
        match next_frame(socket, timeout).await {
            ServerFrame::Accepted { .. } => {}
            ServerFrame::Committed { seq, .. } => committed = Some(seq),
            ServerFrame::Confirmed { result, .. } => return Ok((committed, result)),
            ServerFrame::Error { code, message, .. } => return Err((code, message)),
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
}

/// Sends one command and returns its raw wire `Confirmed` result, panicking on error.
pub(crate) async fn send_command_raw(
    socket: &mut WsStream,
    id: Id,
    command: CommandCall,
    timeout: Option<Duration>,
) -> Value {
    match try_command_raw(socket, id, command, timeout).await {
        Ok((_, value)) => value,
        Err((code, message)) => panic!("command failed: {code:?}: {message}"),
    }
}

/// The pre-receipt view of a Message result, for tests that predate it.
///
/// The wire result is the `targets` receipt; these tests read the old single
/// Run and Group fields, so keep both projections in one place until they are
/// rewritten.
pub(crate) fn send_view(result: &Value) -> Value {
    let Some(targets) = result["targets"].as_array() else {
        return result.clone();
    };
    let first = targets.first();
    let runs = targets
        .iter()
        .map(|target| {
            json!({
                "bot": target["bot"],
                "run": target["run"],
                "position": target["position"].as_u64().unwrap_or(1),
            })
        })
        .collect::<Vec<_>>();
    let mut view = json!({
        "message": result["message"],
        "sender": result["sender"],
        "status": first.and_then(|target| target["kind"].as_str()).unwrap_or("sent"),
        "runs": runs,
        "settled": true,
    });
    if let Some(first) = first {
        view["run"] = first["run"].clone();
        if let Some(position) = first["position"].as_u64() {
            view["position"] = json!(position);
        }
        if let Some(cwd) = first["cwd"].as_str() {
            view["cwd"] = json!(cwd);
        }
        if matches!(first["kind"].as_str(), Some("answered" | "expired")) {
            view["question"] = first["question"].clone();
        }
    }
    view
}
