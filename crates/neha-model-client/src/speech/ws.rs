//! Shared WebSocket plumbing for the speech sessions.
//!
//! Realtime transcription, synthesis, and dialog sessions all dial one Provider
//! socket under the same egress policy as the client's HTTP requests, build
//! their handshake headers from the Provider credential, encode client frames,
//! and map transport failures onto the shared error vocabulary. Keeping that
//! one implementation here means the name policy, DNS filtering, proxy
//! refusal, secret scrubbing, and 16 kHz to 24 kHz resampler cannot drift
//! between sessions.

use std::net::SocketAddr;
use std::sync::Arc;

use futures_util::{Sink, SinkExt};
use neha::redact::SecretSet;
use neha::usage::{ProviderScope, Usage};
use reqwest::dns::Resolve;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::Error as WsError;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, client_async_tls_with_config};

use super::{ModelClient, ModelError, map_status, request_error};
use crate::{TransportKind, classify_transport, http_status_detail, truncate_detail};

/// The largest WebSocket message accepted from a Provider.
const MAX_WS_MESSAGE_BYTES: usize = 1024 * 1024;
/// How long the WebSocket handshake may take, the same as an HTTP connection.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// How long a closing handshake may take before the socket is dropped.
pub(super) const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// One Provider WebSocket address with the headers its handshake carries.
pub(super) struct Endpoint {
    pub(super) url: String,
    pub(super) headers: Vec<(&'static str, String)>,
}

pub(super) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

impl ModelClient {
    /// Opens a WebSocket to `endpoint` under the egress rules an HTTP request
    /// of `scope` follows.
    ///
    /// Name policy checks, DNS resolution, dialing, TLS, and the WebSocket
    /// handshake share one [`HANDSHAKE_TIMEOUT`] deadline, so a blackholed
    /// address fails instead of hanging past it.
    pub(super) async fn open_socket(
        &self,
        endpoint: &Endpoint,
        scope: ProviderScope,
    ) -> Result<Socket, ModelError> {
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, self.dial_socket(endpoint, scope)).await {
            Ok(result) => result,
            Err(_) => Err(handshake_timeout()),
        }
    }

    /// Resolves, dials, and handshakes one Provider socket with no deadline of
    /// its own; [`open_socket`](Self::open_socket) bounds the whole exchange.
    ///
    /// A Deployment Provider is trusted. A tenant Provider is refused when
    /// the deployment routes tenant requests through an outbound proxy, which
    /// cannot carry this socket; its host is checked before DNS, and unless
    /// the deployment allows private endpoints its DNS answers are filtered
    /// like an HTTP request's. `wss` uses rustls with the native root store.
    async fn dial_socket(
        &self,
        endpoint: &Endpoint,
        scope: ProviderScope,
    ) -> Result<Socket, ModelError> {
        let security = &self.pools.security;
        if scope != ProviderScope::Deployment && security.outbound_proxy.is_some() {
            return Err(ModelError::Transport {
                kind: TransportKind::Policy,
                detail: "realtime speech cannot run through the deployment's outbound proxy; the batch speech endpoint serves this call".to_owned(),
            });
        }
        let url = reqwest::Url::parse(&endpoint.url).map_err(|_| invalid_url())?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let port = url.port_or_known_default().unwrap_or(443);
        let stream = if scope == ProviderScope::Deployment || self.pools.unrestricted {
            TcpStream::connect((host.as_str(), port))
                .await
                .map_err(|error| io_error(&error))?
        } else {
            if !crate::private_endpoints_for_test()
                && !neha_net::net::endpoint_is_allowed(security, &host, false)
            {
                return Err(policy_refusal());
            }
            let resolver = neha_net::net::EgressResolver::with_allowlist(
                false,
                Arc::clone(&security.outbound_allowlist),
            );
            let name = host
                .parse::<reqwest::dns::Name>()
                .map_err(|_| invalid_url())?;
            let addresses: Vec<SocketAddr> = resolver
                .resolve(name)
                .await
                .map_err(|error| boxed_error(&*error))?
                .map(|address| SocketAddr::new(address.ip(), port))
                .collect();
            TcpStream::connect(addresses.as_slice())
                .await
                .map_err(|error| io_error(&error))?
        };
        let mut handshake = endpoint
            .url
            .as_str()
            .into_client_request()
            .map_err(|_| invalid_url())?;
        for (name, value) in &endpoint.headers {
            let value = HeaderValue::from_str(value).map_err(|_| {
                request_error("the Provider credential cannot be sent as an Authorization header")
            })?;
            handshake.headers_mut().insert(*name, value);
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_WS_MESSAGE_BYTES));
        // Audio frames are small and time-sensitive; Nagle would only batch
        // them behind an unacknowledged one.
        let _ = stream.set_nodelay(true);
        match client_async_tls_with_config(handshake, stream, Some(config), None).await {
            Ok((socket, _response)) => Ok(socket),
            Err(WsError::Http(response)) => Err(http_error(response.status())),
            Err(error) => Err(ws_error(error)),
        }
    }
}

/// The base address as a `ws` or `ws`-over-TLS URL.
pub(super) fn parse_base(base_url: &str) -> Result<reqwest::Url, ModelError> {
    let mut url = reqwest::Url::parse(base_url.trim_end_matches('/')).map_err(|_| invalid_url())?;
    let scheme = match url.scheme() {
        "https" | "wss" => "wss",
        "http" | "ws" => "ws",
        _ => return Err(invalid_url()),
    };
    url.set_scheme(scheme).map_err(|_| invalid_url())?;
    Ok(url)
}

/// Appends `segment` to the base path, keeping any prefix the base carries.
pub(super) fn push_segment(url: &mut reqwest::Url, segment: &str) {
    let mut path = url.path().trim_end_matches('/').to_owned();
    path.push('/');
    path.push_str(segment);
    url.set_path(&path);
}

/// The Authorization header an API key attaches; an empty key attaches none.
pub(super) fn bearer(api_key: &str) -> Result<Vec<(&'static str, String)>, ModelError> {
    if api_key.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value = format!("Bearer {}", api_key.trim());
    if HeaderValue::from_str(&value).is_err() {
        return Err(request_error(
            "the Provider credential cannot be sent as an Authorization header",
        ));
    }
    Ok(vec![("authorization", value)])
}

/// The secrets a Provider error message is scrubbed of.
pub(super) fn scrub_set(api_key: &str) -> SecretSet {
    if api_key.trim().is_empty() {
        SecretSet::empty()
    } else {
        SecretSet::single(api_key.trim())
    }
}

/// The failure a Provider reported inside a stream, scrubbed of the credential.
pub(super) fn stream_error(value: &Value, secrets: &SecretSet) -> ModelError {
    let message = [
        "/error/message",
        "/error/code",
        "/error/type",
        "/header/error_message",
        "/header/error_code",
        "/payload/output/message",
    ]
    .into_iter()
    .filter_map(|pointer| value.pointer(pointer).and_then(Value::as_str))
    .find(|text| !text.is_empty())
    .unwrap_or("the Provider reported an error")
    .to_owned();
    ModelError::ProviderStream {
        message: secrets.scrub_text(&truncate_detail(&message)),
        usage: Usage::default(),
        reported_cost_micro_usd: None,
        retryable: false,
    }
}

/// Writes one JSON frame and flushes it, so the Provider reads it now.
pub(super) async fn send_json<S>(writer: &mut S, frame: &Value) -> Result<(), ModelError>
where
    S: Sink<Message, Error = WsError> + Unpin,
{
    writer
        .send(Message::text(frame.to_string()))
        .await
        .map_err(ws_error)?;
    writer.flush().await.map_err(ws_error)
}

/// Resamples 16 kHz mono PCM16 to 24 kHz by linear interpolation that carries
/// its position across chunk boundaries.
#[derive(Default)]
pub(super) struct Resampler16To24 {
    /// Input samples not yet consumed past, indexed from `start`.
    pending: Vec<i16>,
    /// The absolute input index of `pending[0]`.
    start: u64,
    /// The absolute index the next output sample takes.
    out: u64,
    /// The trailing byte of an odd-length chunk, completed by the next one.
    odd: Option<u8>,
}

impl Resampler16To24 {
    /// Appends 16 kHz bytes and returns every 24 kHz sample they complete.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.pending.extend(samples(bytes, &mut self.odd));
        // Output `n` reads input position `2n / 3`.
        let next = (self.out * 2 / 3).saturating_sub(self.start) as usize;
        let consumed = next.min(self.pending.len());
        self.pending.drain(..consumed);
        self.start += consumed as u64;
        let mut out = Vec::new();
        while let Some(value) = self.next_sample() {
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    /// The next output sample, once both inputs it interpolates have arrived.
    fn next_sample(&mut self) -> Option<i16> {
        let position = self.out * 2;
        let index = (position / 3).checked_sub(self.start)? as usize;
        let low = *self.pending.get(index)?;
        let third = position % 3;
        let value = if third == 0 {
            low
        } else {
            let high = *self.pending.get(index + 1)?;
            interpolate(low, high, third)
        };
        self.out += 1;
        Some(value)
    }
}

/// Decodes PCM16 little-endian bytes, completing an odd trailing byte from
/// the previous chunk and keeping this chunk's own for the next.
fn samples(bytes: &[u8], odd: &mut Option<u8>) -> Vec<i16> {
    let mut bytes = bytes;
    let mut samples = Vec::with_capacity(bytes.len() / 2 + 1);
    if let Some(low) = odd.take() {
        match bytes.split_first() {
            Some((&high, rest)) => {
                samples.push(i16::from_le_bytes([low, high]));
                bytes = rest;
            }
            None => *odd = Some(low),
        }
    }
    if bytes.len() % 2 == 1 {
        *odd = Some(bytes[bytes.len() - 1]);
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    samples.extend(pairs.iter().map(|pair| i16::from_le_bytes(*pair)));
    samples
}

/// The sample `third` of the way (in thirds) from `low` to `high`, rounded
/// half away from zero.
fn interpolate(low: i16, high: i16, third: u64) -> i16 {
    let span = (high as i32 - low as i32) * third as i32;
    let rounded = if span >= 0 {
        (span + 1) / 3
    } else {
        -((-span + 1) / 3)
    };
    (low as i32 + rounded).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// A failed WebSocket exchange, in the shared vocabulary.
pub(super) fn ws_error(error: WsError) -> ModelError {
    match error {
        WsError::Io(inner) => io_error(&inner),
        WsError::Http(response) => http_error(response.status()),
        WsError::ConnectionClosed | WsError::AlreadyClosed => closed_error(),
        other => ModelError::Transport {
            kind: TransportKind::Other,
            detail: truncate_detail(&other.to_string()),
        },
    }
}

/// A realtime connection the Provider closed before the exchange finished.
pub(super) fn closed_error() -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Stream,
        detail: "the Provider closed the realtime connection".to_owned(),
    }
}

/// A realtime exchange that outlived its deadline.
pub(super) fn timeout_error(detail: &str) -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Timeout,
        detail: detail.to_owned(),
    }
}

/// A handshake that outlived [`HANDSHAKE_TIMEOUT`].
fn handshake_timeout() -> ModelError {
    timeout_error("the realtime handshake timed out")
}

/// A handshake the Provider refused, in the shared vocabulary.
fn http_error(status: StatusCode) -> ModelError {
    map_status(status, None, http_status_detail(status), String::new())
}

/// A failed socket or DNS exchange, in the shared vocabulary.
fn io_error(error: &std::io::Error) -> ModelError {
    let mut causes = vec![error.to_string()];
    causes.extend(crate::transport_causes(error));
    ModelError::Transport {
        kind: classify_transport(error.kind() == std::io::ErrorKind::TimedOut, &causes),
        detail: truncate_detail(&causes.join(": ")),
    }
}

/// A failed DNS resolution: a policy refusal keeps its own kind, and any
/// other cause reads like the transport failure it is.
fn boxed_error(error: &(dyn std::error::Error + 'static)) -> ModelError {
    if error
        .downcast_ref::<neha_net::net::OutboundPolicyError>()
        .is_some()
    {
        return ModelError::Transport {
            kind: TransportKind::Policy,
            detail: "the Provider address resolved to a non-public address blocked by the deployment's outbound policy".to_owned(),
        };
    }
    if let Some(inner) = error.downcast_ref::<std::io::Error>() {
        return io_error(inner);
    }
    ModelError::Transport {
        kind: TransportKind::Dns,
        detail: truncate_detail(&error.to_string()),
    }
}

/// The failure of an address the outbound policy refuses.
fn policy_refusal() -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Policy,
        detail: "the Provider address is not allowed by the deployment's outbound policy"
            .to_owned(),
    }
}

/// The failure of an address that is not a URL the client can reach.
fn invalid_url() -> ModelError {
    ModelError::Transport {
        kind: TransportKind::Policy,
        detail: "the Provider address is not a valid URL".to_owned(),
    }
}
