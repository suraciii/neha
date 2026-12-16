//! The laptop-side relay client.
//!
//! It holds one outbound WebSocket to the relay, answers the signed
//! challenge, then carries Yamux streams to the local `neha serve` process.
//! The relay server opens every stream and writes a small header naming the
//! visitor address before the proxied HTTP bytes.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::SigningKey;
use futures_util::{SinkExt as _, StreamExt as _};
use thiserror::Error;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_util::compat::TokioAsyncReadCompatExt as _;
use url::Url;

use crate::protocol::{
    ERROR_AUTH_FAILED, HandshakeMessage, NONCE_BYTES, PROTOCOL_VERSION, decode_b64, derive_slug,
    sign_auth,
};
use crate::tunnel::{TunnelStream, read_stream_header, tunnel_stream, yamux_config};

/// How long the WebSocket handshake waits for a control message.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The first retry delay after a failed connection.
const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
/// The longest retry delay.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// The base interval between tunnel heartbeats.
const HEARTBEAT_BASE: Duration = Duration::from_secs(20);
/// The random extra delay added to each heartbeat, spreading reconnects.
const HEARTBEAT_JITTER_SECS: u64 = 10;
/// How long an idle tunnel waits for any peer frame (including pongs).
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(75);
/// The buffer between the WebSocket bridge and Yamux.
const BRIDGE_BUFFER_BYTES: usize = 256 * 1024;

/// The connection state a `neha serve` caller reports on stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientStatus {
    /// The handshake succeeded and the tunnel is carrying streams.
    Connected,
    /// The relay refused the invite token; the client stopped retrying.
    AuthFailed,
    /// The tunnel is not connected (never connected, or dropped and retrying).
    Disconnected,
}

impl ClientStatus {
    /// The stable lowercase word printed after `Relay status: `.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::AuthFailed => "auth_failed",
            Self::Disconnected => "disconnected",
        }
    }
}

/// Why the client stopped for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientOutcome {
    /// The relay refused the token. No retry follows.
    AuthFailed,
}

/// A relay identity that cannot be loaded or created.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// The key file could not be read or written.
    #[error("the relay key at {path} cannot be used: {message}")]
    Io {
        /// The key path.
        path: PathBuf,
        /// The underlying reason.
        message: String,
    },
    /// The key file did not carry a 32-byte Ed25519 secret.
    #[error("the relay key at {path} is not a valid Ed25519 key")]
    Format {
        /// The key path.
        path: PathBuf,
    },
}

/// One laptop's stable relay identity.
pub struct RelayIdentity {
    signing_key: SigningKey,
    /// The 16-character subdomain label derived from the public key.
    pub slug: String,
}

impl RelayIdentity {
    /// Loads `$NEHA_HOME/host/relay.key` or creates it with mode 0600.
    ///
    /// The file is the base64url encoding of the 32-byte Ed25519 secret. An
    /// existing unreadable or malformed file is never replaced: overwriting it
    /// would silently change the laptop's public address.
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        let io_error = |message: String| IdentityError::Io {
            path: path.to_path_buf(),
            message,
        };
        if !path.exists() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| io_error(error.to_string()))?;
            }
            let mut secret = [0_u8; 32];
            rand::Rng::fill_bytes(&mut rand::rng(), &mut secret);
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            match options.open(path) {
                Ok(mut file) => {
                    use std::io::Write as _;
                    let encoded = crate::protocol::encode_b64(&secret);
                    file.write_all(encoded.as_bytes())
                        .and_then(|()| file.write_all(b"\n"))
                        .map_err(|error| io_error(error.to_string()))?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt as _;
                        let _ =
                            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(io_error(error.to_string())),
            }
        }
        let text = std::fs::read_to_string(path).map_err(|error| io_error(error.to_string()))?;
        let secret = decode_b64(text.trim()).map_err(|_| IdentityError::Format {
            path: path.to_path_buf(),
        })?;
        let secret: [u8; 32] = secret.try_into().map_err(|_| IdentityError::Format {
            path: path.to_path_buf(),
        })?;
        let signing_key = SigningKey::from_bytes(&secret);
        let slug = derive_slug(&signing_key.verifying_key().to_bytes());
        Ok(Self { signing_key, slug })
    }

    /// The base64url public key sent in the auth message.
    #[must_use]
    pub fn public_key(&self) -> String {
        crate::protocol::encode_b64(&self.signing_key.verifying_key().to_bytes())
    }
}

/// A handler for one accepted tunnel stream.
///
/// The client spawns each handler; it owns the stream for its whole lifetime.
pub type StreamFuture = Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>>;
/// The callback that serves one accepted tunnel stream.
pub type StreamHandler =
    dyn Fn(TunnelStream, Option<SocketAddr>) -> StreamFuture + Send + Sync + 'static;

/// Everything one client run needs.
pub struct ClientOptions {
    /// The relay origin (`https://relay.example.com`).
    pub relay_url: Url,
    /// The invite token, when the relay requires one.
    pub token: Option<String>,
    /// Where the identity key lives.
    pub key_path: PathBuf,
    /// Receives each connection-state transition.
    pub on_status: Arc<dyn Fn(ClientStatus) + Send + Sync>,
    /// Serves each stream the relay opens.
    pub on_stream: Arc<StreamHandler>,
}

/// Connects with exponential backoff until the relay refuses the token.
///
/// Network failures retry after 1, 2, 4, 8, 16, then 30 seconds; a successful
/// connection resets the delay. The `on_status` callback runs once per state
/// transition, so an unreachable relay reports `Disconnected` once, not once
/// per retry.
pub async fn run_client(options: ClientOptions) -> Result<ClientOutcome, IdentityError> {
    let identity = RelayIdentity::load_or_create(&options.key_path)?;
    let mut reporter = Reporter {
        last: None,
        on_status: Arc::clone(&options.on_status),
    };
    let mut delay = INITIAL_BACKOFF;
    loop {
        match connect_once(&options, &identity, &mut reporter).await {
            Attempt::AuthFailed => {
                reporter.report(ClientStatus::AuthFailed);
                return Ok(ClientOutcome::AuthFailed);
            }
            Attempt::Ended { connected } => {
                if connected {
                    delay = INITIAL_BACKOFF;
                }
                reporter.report(ClientStatus::Disconnected);
                tokio::time::sleep(delay).await;
                if !connected {
                    delay = (delay * 2).min(MAX_BACKOFF);
                }
            }
        }
    }
}

struct Reporter {
    last: Option<ClientStatus>,
    on_status: Arc<dyn Fn(ClientStatus) + Send + Sync>,
}

impl Reporter {
    fn report(&mut self, status: ClientStatus) {
        if self.last != Some(status) {
            self.last = Some(status);
            (self.on_status)(status);
        }
    }
}

enum Attempt {
    AuthFailed,
    Ended { connected: bool },
}

async fn connect_once(
    options: &ClientOptions,
    identity: &RelayIdentity,
    reporter: &mut Reporter,
) -> Attempt {
    let mut url = options.relay_url.clone();
    let scheme = match url.scheme() {
        "https" | "wss" => "wss",
        "http" | "ws" => "ws",
        other => {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.client.bad_scheme",
                scheme = other,
                "the relay URL scheme is not supported"
            );
            return Attempt::Ended { connected: false };
        }
    };
    if url.set_scheme(scheme).is_err() {
        return Attempt::Ended { connected: false };
    }
    url.set_path("/v1/tunnel");
    let url_text = url.to_string();
    let Ok(mut request) = url_text.as_str().into_client_request() else {
        return Attempt::Ended { connected: false };
    };
    if let Some(token) = &options.token {
        let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) else {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.client.bad_token",
                "the invite token cannot be sent as an Authorization header"
            );
            return Attempt::AuthFailed;
        };
        request.headers_mut().insert("authorization", value);
    }
    let mut ws = match tokio_tungstenite::connect_async(request).await {
        Ok((ws, _response)) => ws,
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if matches!(response.status().as_u16(), 401 | 403) =>
        {
            return Attempt::AuthFailed;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.client.connect_failed",
                error = %error,
                "the relay connection failed"
            );
            return Attempt::Ended { connected: false };
        }
    };
    let Ok(challenge) = recv_handshake(&mut ws).await else {
        return Attempt::Ended { connected: false };
    };
    let (nonce_b64, relay_domain) = match challenge {
        HandshakeMessage::Challenge {
            nonce,
            relay_domain,
            protocol,
        } if protocol == PROTOCOL_VERSION => (nonce, relay_domain),
        HandshakeMessage::Error { code, .. } if code == ERROR_AUTH_FAILED => {
            return Attempt::AuthFailed;
        }
        _ => return Attempt::Ended { connected: false },
    };
    let Ok(nonce) = decode_b64(&nonce_b64) else {
        return Attempt::Ended { connected: false };
    };
    if nonce.len() != NONCE_BYTES {
        return Attempt::Ended { connected: false };
    }
    let (pubkey, signature) = sign_auth(&identity.signing_key, &nonce, &relay_domain);
    let auth = HandshakeMessage::Auth {
        pubkey,
        signature,
        protocol: PROTOCOL_VERSION,
    };
    if send_handshake(&mut ws, &auth).await.is_err() {
        return Attempt::Ended { connected: false };
    }
    let Ok(answer) = recv_handshake(&mut ws).await else {
        return Attempt::Ended { connected: false };
    };
    let max_streams = match answer {
        HandshakeMessage::Welcome {
            slug,
            external_origin,
            max_streams,
        } => {
            let valid_origin = url::Url::parse(&external_origin).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
            });
            let origin_matches =
                match crate::relay_url::relay_external_origin(&options.relay_url, &identity.slug) {
                    Ok(expected) => expected == external_origin,
                    Err(crate::relay_url::RelayUrlError::NotDnsHost) => true,
                    Err(_) => false,
                };
            if slug != identity.slug || !valid_origin || !origin_matches || max_streams == 0 {
                tracing::warn!(
                    target: "neha::relay",
                    event = "relay.client.welcome_rejected",
                    slug = %slug,
                    external_origin = %external_origin,
                    max_streams,
                    "the relay welcome did not match the local tunnel identity"
                );
                return Attempt::Ended { connected: false };
            }
            max_streams
        }
        HandshakeMessage::Error { code, .. } if code == ERROR_AUTH_FAILED => {
            return Attempt::AuthFailed;
        }
        _ => return Attempt::Ended { connected: false },
    };
    reporter.report(ClientStatus::Connected);
    let io = spawn_bridge(ws);
    let mut connection =
        yamux::Connection::new(io.compat(), yamux_config(max_streams), yamux::Mode::Client);
    loop {
        match std::future::poll_fn(|cx| connection.poll_next_inbound(cx)).await {
            Some(Ok(stream)) => {
                let on_stream = Arc::clone(&options.on_stream);
                tokio::spawn(async move {
                    let mut stream = tunnel_stream(stream);
                    match read_stream_header(&mut stream).await {
                        Ok(peer) => on_stream(stream, peer).await,
                        Err(error) => {
                            tracing::debug!(
                                target: "neha::relay",
                                event = "relay.client.bad_stream",
                                error = %error,
                                "a relay stream carried no valid header"
                            );
                        }
                    }
                });
            }
            Some(Err(error)) => {
                tracing::debug!(
                    target: "neha::relay",
                    event = "relay.client.yamux_ended",
                    error = %error,
                    "the tunnel multiplexer ended"
                );
                break;
            }
            None => break,
        }
    }
    Attempt::Ended { connected: true }
}

async fn recv_handshake<S>(ws: &mut WebSocketStream<S>) -> Result<HandshakeMessage, ()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let next = tokio::time::timeout(HANDSHAKE_TIMEOUT, ws.next())
        .await
        .map_err(|_| ())?
        .ok_or(())?
        .map_err(|_| ())?;
    match next {
        Message::Text(text) => serde_json::from_str(text.as_str()).map_err(|_| ()),
        _ => Err(()),
    }
}

async fn send_handshake<S>(
    ws: &mut WebSocketStream<S>,
    message: &HandshakeMessage,
) -> Result<(), ()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let text = serde_json::to_string(message).map_err(|_| ())?;
    ws.send(Message::Text(text.into())).await.map_err(|_| ())
}

/// Adapts one WebSocket into a byte stream for Yamux.
///
/// Reader and writer tasks share a bounded duplex buffer; dropping either half
/// ends the other, so a closed tunnel closes the WebSocket promptly. Pings run
/// every 20-30 seconds and the reader drops a tunnel that sends nothing for 75
/// seconds, which detects a half-open connection even when TCP has not failed.
fn spawn_bridge<S>(ws: WebSocketStream<S>) -> tokio::io::DuplexStream
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sink, stream) = ws.split();
    let (yamux_side, local) = tokio::io::duplex(BRIDGE_BUFFER_BYTES);
    let (mut local_read, mut local_write) = tokio::io::split(local);
    let (flush_tx, mut flush_rx) = mpsc::channel::<()>(1);
    let writer = async move {
        let mut sink = sink;
        let mut buffer = vec![0_u8; 64 * 1024];
        let mut next_heartbeat = Instant::now() + heartbeat_delay();
        loop {
            tokio::select! {
                read = local_read.read(&mut buffer) => match read {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if sink
                            .send(Message::Binary(bytes::Bytes::copy_from_slice(&buffer[..read])))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                },
                Some(()) = flush_rx.recv() => {
                    if sink.flush().await.is_err() {
                        break;
                    }
                }
                () = tokio::time::sleep_until(next_heartbeat) => {
                    next_heartbeat = Instant::now() + heartbeat_delay();
                    if sink
                        .send(Message::Ping(bytes::Bytes::from_static(b"neha")))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = sink.close().await;
    };
    let reader = async move {
        let mut stream = stream;
        loop {
            let next = match tokio::time::timeout(READ_IDLE_TIMEOUT, stream.next()).await {
                Ok(Some(Ok(message))) => message,
                _ => break,
            };
            match next {
                Message::Binary(data) => {
                    if local_write.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Message::Ping(_) | Message::Pong(_) => {
                    let _ = flush_tx.try_send(());
                }
                Message::Close(_) => break,
                Message::Text(_) | Message::Frame(_) => {}
            }
        }
        let _ = local_write.shutdown().await;
    };
    tokio::spawn(async move {
        tokio::select! {
            () = writer => {}
            () = reader => {}
        }
    });
    yamux_side
}

fn heartbeat_delay() -> Duration {
    use rand::RngExt as _;
    let mut rng = rand::rng();
    let jitter = rng.random_range(0..=HEARTBEAT_JITTER_SECS);
    HEARTBEAT_BASE + Duration::from_secs(jitter)
}
