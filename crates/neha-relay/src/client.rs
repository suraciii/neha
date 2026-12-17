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
use std::sync::atomic::{AtomicU64, Ordering};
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
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_util::compat::TokioAsyncReadCompatExt as _;
use url::Url;
use zeroize::Zeroize as _;

use crate::protocol::{
    ERROR_AUTH_FAILED, HandshakeMessage, NONCE_BYTES, PROTOCOL_VERSION, decode_b64, derive_slug,
    sign_auth,
};
use crate::tunnel::{
    MAX_WS_MESSAGE_BYTES, TunnelStream, read_stream_header, tunnel_stream, yamux_config,
};

/// Makes concurrent first-write temporary key names unique within a process.
static TEMP_KEY_COUNTER: AtomicU64 = AtomicU64::new(0);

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
    /// would silently change the laptop's public address. A newly created key
    /// is written to a same-directory temporary file and published with a
    /// no-replace hard link, so concurrent first starts all end up reading the
    /// one key that won publication.
    pub fn load_or_create(path: &Path) -> Result<Self, IdentityError> {
        let io_error = |message: String| IdentityError::Io {
            path: path.to_path_buf(),
            message,
        };
        let exists = match std::fs::symlink_metadata(path) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(io_error(error.to_string())),
        };
        if !exists {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| io_error(error.to_string()))?;
            }
            let mut secret = [0_u8; 32];
            rand::Rng::fill_bytes(&mut rand::rng(), &mut secret);
            let mut encoded = crate::protocol::encode_b64(&secret);
            let Some(file_name) = path.file_name() else {
                secret.zeroize();
                encoded.zeroize();
                return Err(io_error("the key path has no file name".to_owned()));
            };
            let mut temp_name = file_name.to_os_string();
            let suffix: u64 = rand::RngExt::random(&mut rand::rng());
            let serial = TEMP_KEY_COUNTER.fetch_add(1, Ordering::Relaxed);
            temp_name.push(format!(".tmp-{serial}-{suffix:016x}"));
            let temp_path = path.with_file_name(temp_name);
            let created = write_private_key_file(&temp_path, &encoded, &io_error);
            if let Err(error) = created {
                secret.zeroize();
                encoded.zeroize();
                let _ = std::fs::remove_file(&temp_path);
                return Err(error);
            }
            // Publish only if the target still does not exist: `rename` would
            // silently replace a key another first start just published, while
            // `hard_link` fails with `AlreadyExists` in exactly that race.
            // On filesystems without hard-link support, fall back to exclusive
            // creation directly on `path`.
            let published = match std::fs::hard_link(&temp_path, path) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&temp_path);
                    sync_parent_dir(path);
                    Ok(())
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let _ = std::fs::remove_file(&temp_path);
                    Ok(())
                }
                Err(error) if is_hard_link_unsupported(&error) => {
                    let _ = std::fs::remove_file(&temp_path);
                    match write_private_key_file_or_exists(path, &encoded, &io_error) {
                        Ok(true) => {
                            sync_parent_dir(path);
                            Ok(())
                        }
                        Ok(false) => Ok(()),
                        Err(fallback_error) => Err(fallback_error),
                    }
                }
                Err(error) => {
                    let _ = std::fs::remove_file(&temp_path);
                    Err(io_error(error.to_string()))
                }
            };
            secret.zeroize();
            encoded.zeroize();
            published?;
        }
        let mut text =
            std::fs::read_to_string(path).map_err(|error| io_error(error.to_string()))?;
        let decoded = decode_b64(text.trim());
        text.zeroize();
        let mut decoded = decoded.map_err(|_| IdentityError::Format {
            path: path.to_path_buf(),
        })?;
        let secret_result: Result<[u8; 32], _> = decoded.as_slice().try_into();
        decoded.zeroize();
        let mut secret = secret_result.map_err(|_| IdentityError::Format {
            path: path.to_path_buf(),
        })?;
        let signing_key = SigningKey::from_bytes(&secret);
        secret.zeroize();
        let slug = derive_slug(&signing_key.verifying_key().to_bytes());
        Ok(Self { signing_key, slug })
    }

    /// The base64url public key sent in the auth message.
    #[must_use]
    pub fn public_key(&self) -> String {
        crate::protocol::encode_b64(&self.signing_key.verifying_key().to_bytes())
    }
}

fn write_private_key_file(
    path: &Path,
    encoded: &str,
    io_error: &impl Fn(String) -> IdentityError,
) -> Result<(), IdentityError> {
    let _ = write_private_key_file_inner(path, encoded, false, io_error)?;
    Ok(())
}

fn write_private_key_file_or_exists(
    path: &Path,
    encoded: &str,
    io_error: &impl Fn(String) -> IdentityError,
) -> Result<bool, IdentityError> {
    write_private_key_file_inner(path, encoded, true, io_error)
}

fn write_private_key_file_inner(
    path: &Path,
    encoded: &str,
    allow_existing: bool,
    io_error: &impl Fn(String) -> IdentityError,
) -> Result<bool, IdentityError> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if allow_existing && error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Ok(false);
        }
        Err(error) => return Err(io_error(error.to_string())),
    };
    if let Err(error) = file
        .write_all(encoded.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all())
    {
        let _ = std::fs::remove_file(path);
        return Err(io_error(error.to_string()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(error) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            let _ = std::fs::remove_file(path);
            return Err(io_error(error.to_string()));
        }
    }
    Ok(true)
}

fn is_hard_link_unsupported(error: &std::io::Error) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::CrossesDevices
    ) {
        return true;
    }
    // Linux VFS returns `EPERM` (`ErrorKind::PermissionDenied`) from `link(2)`
    // on filesystems without hard-link support such as FAT32, exFAT, and some
    // FUSE mounts. `write_private_key_file` already proved write access to the
    // parent directory, and the fallback opens `path` with `create_new(true)`.
    #[cfg(unix)]
    {
        error.kind() == std::io::ErrorKind::PermissionDenied
    }
    #[cfg(windows)]
    {
        // ERROR_INVALID_FUNCTION (1), ERROR_NOT_SAME_DEVICE (17), ERROR_NOT_SUPPORTED (50)
        matches!(error.raw_os_error(), Some(1 | 17 | 50))
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = std::fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = path;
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
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_WS_MESSAGE_BYTES));
    let mut ws = match tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        tokio_tungstenite::connect_async_with_config(request, Some(ws_config), true),
    )
    .await
    {
        Ok(Ok((ws, _response))) => ws,
        Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response)))
            if matches!(response.status().as_u16(), 401 | 403) =>
        {
            return Attempt::AuthFailed;
        }
        Ok(Err(error)) => {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.client.connect_failed",
                error = %error,
                "the relay connection failed"
            );
            return Attempt::Ended { connected: false };
        }
        Err(_) => {
            tracing::warn!(
                target: "neha::relay",
                event = "relay.client.connect_timeout",
                "the relay connection timed out"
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
    if !challenge_domain_matches(&options.relay_url, &relay_domain) {
        tracing::warn!(
            target: "neha::relay",
            event = "relay.client.challenge_domain_mismatch",
            relay_domain = %relay_domain,
            "the relay challenge named a different relay domain; refusing to sign"
        );
        return Attempt::Ended { connected: false };
    }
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
    tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
        loop {
            match ws.next().await.ok_or(())?.map_err(|_| ())? {
                Message::Text(text) => return serde_json::from_str(text.as_str()).map_err(|_| ()),
                Message::Ping(_) | Message::Pong(_) => {}
                _ => return Err(()),
            }
        }
    })
    .await
    .map_err(|_| ())?
}

async fn send_handshake<S>(
    ws: &mut WebSocketStream<S>,
    message: &HandshakeMessage,
) -> Result<(), ()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let text = serde_json::to_string(message).map_err(|_| ())?;
    tokio::time::timeout(HANDSHAKE_TIMEOUT, ws.send(Message::Text(text.into())))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}

/// Returns whether a challenge names the relay this client was configured for.
///
/// IP-literal relay URLs keep the existing test-only exemption: they have no
/// DNS relay domain to compare against.
fn challenge_domain_matches(relay_url: &Url, relay_domain: &str) -> bool {
    match crate::relay_url::relay_domain_authority(relay_url) {
        Some(expected) => {
            expected
                == relay_domain
                    .trim()
                    .trim_end_matches('.')
                    .to_ascii_lowercase()
        }
        None => matches!(
            relay_url.host(),
            Some(url::Host::Ipv4(_) | url::Host::Ipv6(_))
        ),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_domain_requires_the_configured_relay_host_and_port() {
        let url = Url::parse("https://relay.example.com/").expect("a relay URL");
        assert!(challenge_domain_matches(&url, "relay.example.com"));
        assert!(challenge_domain_matches(&url, "RELAY.example.com."));
        assert!(!challenge_domain_matches(&url, "other.example.com"));
        let ported = Url::parse("https://relay.example.com:8443/").expect("a relay URL");
        assert!(challenge_domain_matches(&ported, "relay.example.com:8443"));
        assert!(!challenge_domain_matches(&ported, "relay.example.com"));
        let ip = Url::parse("http://127.0.0.1:8080/").expect("an IP relay URL");
        assert!(challenge_domain_matches(&ip, "any.example.com"));
        let ipv6 = Url::parse("http://[::1]:8080/").expect("an IPv6 relay URL");
        assert!(challenge_domain_matches(&ipv6, "any.example.com"));
        let local = Url::parse("http://localhost:41234/").expect("a localhost relay URL");
        assert!(challenge_domain_matches(&local, "localhost:41234"));
    }

    #[cfg(unix)]
    #[test]
    fn a_relay_identity_is_created_privately_and_reused() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("host/relay.key");
        let first = RelayIdentity::load_or_create(&path).expect("the identity is created");
        let mode = std::fs::metadata(&path)
            .expect("the key metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let entries = std::fs::read_dir(path.parent().expect("the key directory"))
            .expect("read the key directory")
            .count();
        assert_eq!(
            entries, 1,
            "the atomic write leaves no temporary file behind"
        );
        let second = RelayIdentity::load_or_create(&path).expect("the identity is reused");
        assert_eq!(first.slug, second.slug);
        assert_eq!(first.public_key(), second.public_key());
    }

    #[test]
    fn a_malformed_existing_key_is_never_replaced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("relay.key");
        std::fs::write(&path, b"not a key").expect("write a malformed key");
        let error = RelayIdentity::load_or_create(&path)
            .err()
            .expect("a malformed key is refused");
        assert!(matches!(error, IdentityError::Format { .. }));
        assert_eq!(
            std::fs::read(&path).expect("read the malformed key"),
            b"not a key"
        );
    }

    #[test]
    fn concurrent_first_starts_agree_on_one_published_key() {
        use std::sync::Barrier;

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("host/relay.key");
        let threads = 8;
        let barrier = Barrier::new(threads);
        let results: Vec<(String, String)> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    let barrier = &barrier;
                    let path = &path;
                    scope.spawn(move || {
                        barrier.wait();
                        let identity = RelayIdentity::load_or_create(path)
                            .expect("the concurrent first start loads the published key");
                        let public_key = identity.public_key();
                        (identity.slug, public_key)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("the identity thread joins"))
                .collect()
        });
        let (first_slug, first_key) = results.first().expect("at least one result");
        for (slug, key) in &results {
            assert_eq!(slug, first_slug);
            assert_eq!(key, first_key);
        }
        let disk = RelayIdentity::load_or_create(&path).expect("the published key is readable");
        assert_eq!(&disk.slug, first_slug);
        assert_eq!(&disk.public_key(), first_key);
        let entries: Vec<_> = std::fs::read_dir(path.parent().expect("the key directory"))
            .expect("read the key directory")
            .map(|entry| entry.expect("a key directory entry").file_name())
            .collect();
        assert_eq!(
            entries,
            vec![std::ffi::OsString::from("relay.key")],
            "no temporary key file is left behind"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path)
                .expect("the published key metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn hard_link_fallback_creates_exclusively_without_replacing_an_existing_key() {
        assert!(is_hard_link_unsupported(&std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "unsupported"
        )));
        assert!(is_hard_link_unsupported(&std::io::Error::new(
            std::io::ErrorKind::CrossesDevices,
            "exdev"
        )));
        #[cfg(unix)]
        assert!(is_hard_link_unsupported(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "eperm"
        )));
        assert!(!is_hard_link_unsupported(&std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "enoent"
        )));

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("relay.key");
        let io_error = |message: String| IdentityError::Io {
            path: path.clone(),
            message,
        };
        assert!(
            write_private_key_file_or_exists(&path, "first-secret", &io_error)
                .expect("first create succeeds")
        );
        assert!(
            !write_private_key_file_or_exists(&path, "second-secret", &io_error)
                .expect("existing file is not an error")
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read key"),
            "first-secret\n"
        );
    }
}
