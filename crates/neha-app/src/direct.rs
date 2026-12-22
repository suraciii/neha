//! Client-side helpers for self-hosted direct pairing and the local bridge.
//!
//! The saved credential records a stable direct target, while every process
//! starts an ephemeral loopback bridge for it. Until a bridge is installed the
//! credential's saved origin is the canonical peer origin; once installed,
//! [`rewrite_credential_for_bridge`] points every request at the bridge and
//! [`gate_cookie_for_url`] supplies the `_neha_bridge_gate` capability only to
//! that exact bridge origin.

use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_computer::daemon::config_directory;
use neha_host_api::HostAccount;
use neha_p2p::codec::ConnectCodeV1;
use neha_p2p::proxy::ProxyEnv;
use neha_p2p::{
    ALPN_COMPUTER, ALPN_HTTP, ALPN_PAIR, EndpointAddr, EndpointId, EndpointOptions, P2pClient,
    P2pIdentity, TransportAddr, relay_entry,
};
use serde::{Deserialize, Serialize};

use crate::host::HostCredential;

/// A stable description of one direct Space, saved beside a credential or in a
/// Computer pairing record.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct DirectTarget {
    /// The Space's endpoint id, base64url encoded.
    pub endpoint_id: String,
    /// Filtered LAN and Tailscale hints, `ip:port`.
    #[serde(default)]
    pub hints: Vec<String>,
    /// The self-hosted relay origin, when one is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// The pinned relay CA SHA-256, lowercase hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_sha256: Option<String>,
    /// The relay's QUIC address discovery port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qad_port: Option<u16>,
    /// A bearer token for the relay; empty for a pure-LAN Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
    /// The Host session cookie name, when the peer also signs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie_name: Option<String>,
    /// The Space identity, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The Space address, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_address: Option<String>,
    /// The Space display name, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
}

impl std::fmt::Debug for DirectTarget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DirectTarget")
            .field("endpoint_id", &self.endpoint_id)
            .field("hints", &self.hints.len())
            .field("relay_url", &self.relay_url)
            .field("ca_sha256", &self.ca_sha256.as_ref().map(|_| "<redacted>"))
            .field("qad_port", &self.qad_port)
            .field(
                "relay_token",
                &self.relay_token.as_ref().map(|_| "<redacted>"),
            )
            .field("cookie_name", &self.cookie_name)
            .field("space_id", &self.space_id)
            .field("space_address", &self.space_address)
            .field("space_name", &self.space_name)
            .finish()
    }
}

impl DirectTarget {
    /// The canonical HTTPS origin used as the saved, bridge-independent URL.
    #[must_use]
    pub(crate) fn peer_origin(&self) -> String {
        peer_origin_from_label(&self.endpoint_id)
    }

    /// Returns whether the target can be dialed at all.
    pub(crate) fn is_usable(&self) -> bool {
        decode_endpoint(&self.endpoint_id).is_ok()
    }
}

/// The installed bridge's public descriptor.
#[derive(Clone, Debug)]
pub(crate) struct DirectBridgeInfo {
    /// The loopback bridge origin the browser or CLI opens.
    pub url: String,
    /// The full `_neha_bridge_gate=<secret>` cookie header.
    pub gate_cookie: String,
    /// The canonical peer origin the bridge represents.
    pub peer_origin: String,
}

/// One locally started bridge and its descriptor.
pub(crate) struct DirectBridgeHandle {
    /// The loopback bridge origin.
    pub url: String,
    /// The full `_neha_bridge_gate=<secret>` cookie header.
    pub gate_cookie: String,
    /// The canonical peer origin the bridge represents.
    pub peer_origin: String,
    /// The running bridge; keep it alive for as long as the caller serves.
    pub bridge: neha_p2p::bridge::LocalBridge,
}

struct HeldBridge {
    _bridge: neha_p2p::bridge::LocalBridge,
}

static BRIDGE: OnceLock<RwLock<Option<DirectBridgeInfo>>> = OnceLock::new();
static HELD: OnceLock<tokio::sync::Mutex<Option<HeldBridge>>> = OnceLock::new();

fn bridge_info_slot() -> &'static RwLock<Option<DirectBridgeInfo>> {
    BRIDGE.get_or_init(|| RwLock::new(None))
}

fn bridge_hold() -> &'static tokio::sync::Mutex<Option<HeldBridge>> {
    HELD.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn decode_endpoint(label: &str) -> Result<EndpointId> {
    let bytes = URL_SAFE_NO_PAD
        .decode(label)
        .context("the direct endpoint id is not base64url")?;
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("the direct endpoint id is not 32 bytes"))?;
    EndpointId::from_bytes(&bytes).context("the direct endpoint id is not a public key")
}

fn peer_origin_from_label(label: &str) -> String {
    decode_endpoint(label).map_or_else(
        |_| "https://invalid.p2p.neha.invalid".to_owned(),
        |id| format!("https://{}.p2p.neha.invalid", neha_p2p::slug16_of(id)),
    )
}

/// Loads the machine's stable P2P client identity.
pub(crate) fn client_identity() -> Result<P2pIdentity> {
    let path = client_identity_path()?;
    P2pIdentity::load_or_create(&path)
        .with_context(|| format!("cannot load the P2P client key {}", path.display()))
}

/// Returns the path of the machine's P2P client identity.
pub(crate) fn client_identity_path() -> Result<std::path::PathBuf> {
    Ok(config_directory()?.join("p2p-peer.key"))
}

fn parse_ca_pin(hex: &str) -> Result<[u8; 32]> {
    let hex = hex.trim();
    if hex.len() != 64 {
        bail!("the direct CA pin is not 64 hex digits");
    }
    let mut pin = [0_u8; 32];
    for (index, byte) in pin.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .context("the direct CA pin is not hexadecimal")?;
    }
    Ok(pin)
}

fn endpoint_options(
    relay_url: Option<&str>,
    ca_sha256: Option<&str>,
    qad_port: Option<u16>,
    relay_token: Option<String>,
) -> Result<EndpointOptions> {
    let Some(url) = relay_url.map(str::trim).filter(|url| !url.is_empty()) else {
        return Ok(EndpointOptions::default());
    };
    let relay: neha_p2p::RelayUrl = url
        .parse()
        .map_err(|_| anyhow::anyhow!("the direct relay URL is not a valid relay origin"))?;
    let mut relays = vec![relay_entry(relay, qad_port, relay_token)];
    let mut ca_tls_config = None;
    if let Some(pin) = ca_sha256.map(parse_ca_pin).transpose()? {
        let host = reqwest::Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .context("the direct relay URL has no host")?;
        ca_tls_config = Some(neha_p2p::tls::ca_tls_config_from_pins(
            std::collections::BTreeMap::from([(host, pin)]),
        ));
    }
    let proxy_url = reqwest::Url::parse(url).ok().and_then(|url| {
        let host = url.host_str()?;
        let port = url.port_or_known_default()?;
        neha_p2p::proxy::proxy_for_target(true, host, port, &ProxyEnv::from_system())
    });
    // Keep the relay array in a variable so a future multi-relay target needs
    // no API change.
    relays.truncate(1);
    Ok(EndpointOptions {
        relays,
        loopback_only: false,
        bind_port: None,
        strict_pq: true,
        ca_tls_config,
        proxy_url,
    })
}

fn endpoint_options_from_target(target: &DirectTarget) -> Result<EndpointOptions> {
    let token = target
        .relay_token
        .clone()
        .or_else(|| std::env::var("NEHA_DIRECT_RELAY_TOKEN").ok())
        .filter(|token| !token.trim().is_empty())
        .map(|token| token.trim().to_owned());
    endpoint_options(
        target.relay_url.as_deref(),
        target.ca_sha256.as_deref(),
        target.qad_port,
        token,
    )
}

fn endpoint_options_from_code(code: &ConnectCodeV1) -> Result<EndpointOptions> {
    let token = code
        .bootstrap_ticket
        .as_ref()
        .map(neha_p2p::codec::AdminBootstrapTicket::encode_token)
        .or_else(|| std::env::var("NEHA_DIRECT_RELAY_TOKEN").ok())
        .filter(|token| !token.trim().is_empty())
        .map(|token| token.trim().to_owned());
    endpoint_options(
        code.relay_url.as_deref(),
        code.ca_sha256.map(|pin| hex(&pin)).as_deref(),
        code.qad_port,
        token,
    )
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn remote_addr_from_target(target: &DirectTarget) -> Result<EndpointAddr> {
    let id = decode_endpoint(&target.endpoint_id)?;
    let mut addrs = Vec::new();
    for hint in &target.hints {
        let addr: std::net::SocketAddr = hint
            .parse()
            .with_context(|| format!("the direct hint {hint:?} is not an ip:port"))?;
        addrs.push(TransportAddr::Ip(addr));
    }
    if let Some(url) = target.relay_url.as_deref()
        && let Ok(relay) = url.parse::<neha_p2p::RelayUrl>()
    {
        addrs.push(TransportAddr::Relay(relay));
    }
    Ok(EndpointAddr::from_parts(id, addrs))
}

/// Installs the process-wide local bridge for one direct target.
///
/// Starting a second bridge in one CLI process replaces the descriptor but
/// keeps the old bridge alive until process exit; commands do not need more
/// than one direct Space at a time.
pub(crate) async fn start_bridge(target: &DirectTarget) -> Result<DirectBridgeHandle> {
    start_bridge_with_alpn(target, ALPN_HTTP).await
}

/// Starts a bridge that serves a Remote Local Computer over `neha-computer/1`.
pub(crate) async fn start_computer_bridge(target: &DirectTarget) -> Result<DirectBridgeHandle> {
    start_bridge_with_alpn(target, ALPN_COMPUTER).await
}

async fn start_bridge_with_alpn(
    target: &DirectTarget,
    alpn: &'static [u8],
) -> Result<DirectBridgeHandle> {
    let identity = client_identity()?;
    let options = endpoint_options_from_target(target)?;
    let client = P2pClient::start(&identity, options)
        .await
        .context("cannot start the P2P client")?;
    let remote = remote_addr_from_target(target)?;
    let slug = neha_p2p::slug16_of(remote.id);
    let bridge = neha_p2p::bridge::LocalBridge::start_with_alpn(
        std::sync::Arc::new(client),
        remote,
        &slug,
        None,
        None,
        alpn,
    )
    .await
    .context("cannot start the local P2P bridge")?;
    Ok(DirectBridgeHandle {
        url: bridge.url.clone(),
        gate_cookie: format!("_neha_bridge_gate={}", bridge.gate_secret),
        peer_origin: target.peer_origin(),
        bridge,
    })
}

/// Starts the process-wide bridge, keeping it alive until process exit.
pub(crate) async fn install_bridge(target: &DirectTarget) -> Result<DirectBridgeInfo> {
    let handle = start_bridge(target).await?;
    let info = DirectBridgeInfo {
        url: handle.url,
        gate_cookie: handle.gate_cookie,
        peer_origin: handle.peer_origin,
    };
    *bridge_hold().lock().await = Some(HeldBridge {
        _bridge: handle.bridge,
    });
    if let Ok(mut slot) = bridge_info_slot().write() {
        *slot = Some(info.clone());
    }
    Ok(info)
}

/// Returns the installed bridge descriptor, when this process started one.
pub(crate) fn installed_bridge() -> Option<DirectBridgeInfo> {
    bridge_info_slot().read().ok().and_then(|slot| slot.clone())
}

/// Returns the bridge gate cookie header only for the exact installed origin.
pub(crate) fn gate_cookie_for_url(url: &str) -> Option<String> {
    let info = installed_bridge()?;
    let requested = reqwest::Url::parse(url).ok()?;
    let bridge = reqwest::Url::parse(&info.url).ok()?;
    (requested.origin() == bridge.origin()).then_some(info.gate_cookie)
}

/// Rewrites saved origins to the installed bridge's origin.
pub(crate) fn rewrite_credential_for_bridge(credential: &mut HostCredential) {
    if credential.direct.is_none() {
        return;
    }
    let Some(info) = installed_bridge() else {
        return;
    };
    credential.url = info.url.clone();
    for space in &mut credential.spaces {
        space.url = info.url.clone();
    }
}

/// Adds the bridge gate cookie to an HTTP client builder only for its origin.
pub(crate) fn with_gate_cookie(
    builder: reqwest::ClientBuilder,
    url: &str,
) -> reqwest::ClientBuilder {
    let Some(cookie) = gate_cookie_for_url(url) else {
        return builder;
    };
    let mut headers = reqwest::header::HeaderMap::new();
    if let Ok(value) = reqwest::header::HeaderValue::from_str(&cookie) {
        headers.insert(reqwest::header::COOKIE, value);
    }
    builder.default_headers(headers)
}

/// Returns the canonical peer origin for display in place of an ephemeral
/// bridge URL.
pub(crate) fn display_origin(url: &str) -> String {
    let Some(info) = installed_bridge() else {
        return url.to_owned();
    };
    let Ok(requested) = reqwest::Url::parse(url) else {
        return url.to_owned();
    };
    let Ok(bridge) = reqwest::Url::parse(&info.url) else {
        return url.to_owned();
    };
    if requested.origin() == bridge.origin() {
        info.peer_origin
    } else {
        url.to_owned()
    }
}

/// Starts the saved direct credential's bridge, when there is one.
pub(crate) async fn bootstrap_saved_credential() -> Result<()> {
    let Ok(credential) = HostCredential::load() else {
        return Ok(());
    };
    let Some(target) = credential.direct.clone() else {
        return Ok(());
    };
    if !target.is_usable() {
        bail!("the saved direct target is not usable; sign in again");
    }
    install_bridge(&target).await?;
    Ok(())
}

/// Extracts one `neha-connect/1:` code from a pasted code or mixed URL.
pub(crate) fn extract_connect_code(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.starts_with("neha-connect/1:") {
        return Some(raw.to_owned());
    }
    let (_, fragment) = raw.split_once('#')?;
    for part in fragment.split('&') {
        if let Some(value) = part.strip_prefix("p2p=") {
            let decoded = percent_decode(value);
            if decoded.starts_with("neha-connect/1:") {
                return Some(decoded);
            }
        }
    }
    None
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2]))
        {
            out.push((high << 4) | low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The parsed pair response.
#[derive(Debug)]
pub(crate) struct PairOutcome {
    /// The new Host session token, for a Client pair.
    pub token: Option<String>,
    /// The signed-in Host account, for a Client pair.
    pub account: Option<HostAccount>,
    /// The Computer identifier, for a Computer pair.
    pub computer: Option<Id>,
    /// The stable direct target for the new peer.
    pub direct: DirectTarget,
}

#[derive(Serialize)]
struct PairRequest<'a> {
    version: u8,
    kind: &'a str,
    code: String,
    device_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
}

#[derive(Deserialize)]
struct PairResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    account: Option<HostAccount>,
    #[serde(default)]
    computer: Option<Id>,
    #[serde(default)]
    direct: Option<DirectTarget>,
}

/// Sends one `neha-pair/1` request and returns the parsed outcome.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn pair_with_code(
    code: &ConnectCodeV1,
    computer: bool,
    device_name: &str,
    credential: Option<String>,
    request_id: Option<String>,
    name: Option<String>,
    workspace: Option<String>,
) -> Result<PairOutcome> {
    let identity = client_identity()?;
    let options = endpoint_options_from_code(code)?;
    let client = P2pClient::start(&identity, options)
        .await
        .context("cannot start the P2P client")?;
    let request = PairRequest {
        version: 1,
        kind: if computer { "computer" } else { "client" },
        code: code
            .encode()
            .context("the connect code cannot be encoded")?,
        device_name: device_name.to_owned(),
        credential,
        request_id,
        name,
        workspace,
    };
    let bytes = serde_json::to_vec(&request).context("cannot encode the pairing request")?;
    let remote = neha_p2p::remote_addr_from_code(code);
    let outcome = tokio::time::timeout(Duration::from_secs(30), async {
        let (mut send, mut recv) = client
            .open_bi(remote, ALPN_PAIR)
            .await
            .context("cannot open the pairing stream")?;
        send.write_all(&bytes)
            .await
            .context("cannot send the pairing request")?;
        send.finish().context("cannot finish the pairing request")?;
        let response = recv
            .read_to_end(64 * 1024)
            .await
            .context("cannot read the pairing response")?;
        if response.len() > 16 * 1024 {
            bail!("the pairing response is too large");
        }
        let parsed: PairResponse =
            serde_json::from_slice(&response).context("the pairing response is not JSON")?;
        if !parsed.ok {
            bail!(
                "{}",
                parsed
                    .error
                    .unwrap_or_else(|| "the Space refused the pairing".to_owned())
            );
        }
        let direct = parsed
            .direct
            .context("the pairing response has no direct target")?;
        Ok(PairOutcome {
            token: parsed.token,
            account: parsed.account,
            computer: parsed.computer,
            direct,
        })
    })
    .await
    .context("the pairing timed out")??;
    client.close().await;
    Ok(outcome)
}
