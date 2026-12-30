//! Client-side helpers for self-hosted direct pairing and the local bridge.
//!
//! The saved credential records a stable direct target, while every process
//! starts an ephemeral loopback bridge for it. Until a bridge is installed the
//! credential's saved origin is the canonical peer origin; once installed,
//! [`rewrite_credential_for_bridge`] points every request at the bridge and
//! [`gate_cookie_for_url`] supplies the `_neha_bridge_gate` capability only to
//! that exact bridge origin.
//!
//! A Space behind a signed-ticket relay hands a paired device a relay grant
//! that lasts a month. [`renew_relay_grant`] asks the Space for a fresh one
//! through the bridge whenever the saved grant is close to expiring, so a
//! long-lived pairing never needs a second code.

use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_computer_daemon::daemon::config_directory;
use neha_host_api::HostAccount;
use neha_host_api::endpoints as host_api;
use neha_host_api::routes::DirectRenewGrantResponse;
use neha_p2p::codec::{ConnectCodeV1, PEER_GRANT_PREFIX, PeerGrant};
use neha_p2p::proxy::ProxyEnv;
use neha_p2p::{
    ALPN_COMPUTER, ALPN_HTTP, ALPN_PAIR, EndpointAddr, EndpointId, EndpointOptions, P2pClient,
    P2pIdentity, TransportAddr, relay_entry,
};
use reqwest::StatusCode;
use reqwest::header::{COOKIE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};

use crate::host::HostCredential;

/// How long before a relay grant expires this device asks the Space for a new one.
const GRANT_RENEW_MARGIN_SECS: u64 = 10 * 24 * 60 * 60;
/// Budget for one renewal request through the local bridge.
const GRANT_RENEW_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a long-lived bridge waits before retrying a failed renewal.
const GRANT_RENEW_RETRY_SECS: u64 = 15 * 60;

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
    /// The P2P client the bridge dials with; a renewed relay grant is applied
    /// here without restarting the bridge.
    pub client: Arc<P2pClient>,
    /// The running bridge; keep it alive for as long as the caller serves.
    pub bridge: neha_p2p::bridge::LocalBridge,
}

struct HeldBridge {
    _bridge: neha_p2p::bridge::LocalBridge,
    _client: Arc<P2pClient>,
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
    let client = Arc::new(
        P2pClient::start(&identity, options)
            .await
            .context("cannot start the P2P client")?,
    );
    let remote = remote_addr_from_target(target)?;
    let slug = neha_p2p::slug16_of(remote.id);
    let bridge = neha_p2p::bridge::LocalBridge::start_with_alpn(
        Arc::clone(&client),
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
        client,
        bridge,
    })
}

/// Starts the process-wide bridge, keeping it alive until process exit.
pub(crate) async fn install_bridge(target: &DirectTarget) -> Result<DirectBridgeInfo> {
    Ok(hold_bridge(start_bridge(target).await?).await)
}

/// Keeps a started bridge alive until process exit and installs its descriptor.
pub(crate) async fn hold_bridge(handle: DirectBridgeHandle) -> DirectBridgeInfo {
    let info = DirectBridgeInfo {
        url: handle.url,
        gate_cookie: handle.gate_cookie,
        peer_origin: handle.peer_origin,
    };
    *bridge_hold().lock().await = Some(HeldBridge {
        _bridge: handle.bridge,
        _client: handle.client,
    });
    if let Ok(mut slot) = bridge_info_slot().write() {
        *slot = Some(info.clone());
    }
    info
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
    let handle = start_bridge(&target).await?;
    renew_relay_grant(&handle, &target, &credential.token, |relay_token| {
        let mut renewed = credential.clone();
        renewed
            .direct
            .as_mut()
            .expect("the credential names a direct target")
            .relay_token = Some(relay_token.to_owned());
        renewed.save()
    })
    .await;
    hold_bridge(handle).await;
    Ok(())
}

/// The saved relay grant when it is close enough to expiring to renew.
///
/// Only a `neha-grant/1:` grant the Space signed can be renewed: a static relay
/// token, a pairing bootstrap ticket, or text that does not parse is left as
/// it is, and a grant with time left is kept until it needs renewing.
#[must_use]
pub(crate) fn relay_grant_due(relay_token: Option<&str>, now_unix: u64) -> Option<PeerGrant> {
    let grant = relay_grant(relay_token)?;
    (grant.exp.saturating_sub(now_unix) < GRANT_RENEW_MARGIN_SECS).then_some(grant)
}

/// The signed grant inside a saved relay token, when it is a grant at all.
fn relay_grant(relay_token: Option<&str>) -> Option<PeerGrant> {
    let token = relay_token
        .map(str::trim)
        .filter(|token| token.starts_with(PEER_GRANT_PREFIX))?;
    PeerGrant::decode_token(token).ok()
}

/// Renews the saved relay grant when it is due, through the bridge that
/// serves this target.
///
/// The request travels over the bridge, so the Space sees it arriving on the
/// P2P connection of the device the grant belongs to. A renewed grant is
/// handed to `persist` first and then to the live endpoint, whose relay
/// (re)connection presents it from now on; the endpoint and its connections
/// are kept. Nothing here may interrupt the session the bridge serves: every
/// failure is recorded at debug level and left for the next start to retry.
/// `bearer_token` is the credential the Space admits this device with.
pub(crate) async fn renew_relay_grant(
    bridge: &DirectBridgeHandle,
    target: &DirectTarget,
    bearer_token: &str,
    persist: impl FnOnce(&str) -> Result<()>,
) {
    if relay_grant_due(target.relay_token.as_deref(), now_unix()).is_none() {
        return;
    }
    let renewed = match request_grant_renewal(&bridge.url, &bridge.gate_cookie, bearer_token).await
    {
        Ok(Some(renewed)) if renewed.relay_token.starts_with(PEER_GRANT_PREFIX) => renewed,
        Ok(_) => {
            tracing::debug!("the Space issued no renewed relay grant; keeping the saved one");
            return;
        }
        Err(error) => {
            tracing::debug!(%error, "the relay grant was not renewed; retrying at the next start");
            return;
        }
    };
    if let Err(error) = persist(&renewed.relay_token) {
        tracing::debug!(%error, "the renewed relay grant was not saved; retrying at the next start");
    }
    if let Err(error) = apply_relay_grant(&bridge.client, target, &renewed.relay_token).await {
        tracing::debug!(%error, "the live bridge kept its previous relay grant");
    }
}

/// Asks the Space behind one local bridge for a fresh relay grant.
///
/// `Ok(None)` means the Space's relay does not use signed tickets, so there
/// is nothing to renew. The request carries the bridge gate and this device's
/// credential only to the bridge origin.
async fn request_grant_renewal(
    bridge_url: &str,
    gate_cookie: &str,
    bearer_token: &str,
) -> Result<Option<DirectRenewGrantResponse>> {
    let url = format!("{bridge_url}{}", host_api::DIRECT_RENEW_GRANT);
    let cookie =
        HeaderValue::from_str(gate_cookie).context("the bridge gate cookie is unusable")?;
    let mut headers = HeaderMap::new();
    headers.insert(COOKIE, cookie);
    // The gate cookie is a default header of this one client, whose only
    // request goes to the bridge origin.
    let client = crate::client::no_redirect_http_builder(&url)
        .default_headers(headers)
        .timeout(GRANT_RENEW_TIMEOUT)
        .build()
        .context("cannot build the relay grant HTTP client")?;
    let response = client
        .post(url.as_str())
        .bearer_auth(bearer_token)
        .json(&serde_json::json!({}))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("the Space could not be reached through the bridge")?;
    match response.status() {
        StatusCode::OK => Ok(Some(
            response
                .json()
                .await
                .context("the Space did not answer with a relay grant")?,
        )),
        StatusCode::NO_CONTENT => Ok(None),
        status => bail!("the Space refused to renew the relay grant ({status})"),
    }
}

/// Replaces the relay grant a live client dials its relay with.
///
/// The endpoint keeps its connections and addresses; its next relay
/// (re)connection presents the new token, so the bridge survives the old
/// grant's expiry without a restart.
async fn apply_relay_grant(
    client: &P2pClient,
    target: &DirectTarget,
    relay_token: &str,
) -> Result<()> {
    let url = target
        .relay_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .context("the direct target has no relay to renew")?;
    let relay: neha_p2p::RelayUrl = url
        .parse()
        .map_err(|_| anyhow::anyhow!("the direct relay URL is not a valid relay origin"))?;
    let entry = Arc::new(relay_entry(
        relay.clone(),
        target.qad_port,
        Some(relay_token.to_owned()),
    ));
    client
        .endpoint()
        .insert_relay(relay, entry)
        .await
        .map(|_| ())
        .context("the P2P endpoint is closed")
}

/// Keeps one long-lived bridge's relay grant fresh while the bridge lives.
///
/// The first renewal happens when the saved grant enters the 10-day margin;
/// a short-lived CLI command renews synchronously instead. The task holds the
/// client only weakly, so dropping the bridge ends it, and it waits in the
/// same wall-clock slices as the Space so a sleeping laptop cannot delay a
/// renewal. A failed attempt retries after a quarter of an hour; nothing here
/// interrupts the bridge.
#[must_use]
pub(crate) fn spawn_relay_grant_renewal(
    client: Weak<P2pClient>,
    bridge_url: String,
    gate_cookie: String,
    target: DirectTarget,
    bearer_token: String,
    persist: impl Fn(&DirectTarget) -> Result<()> + Send + Sync + 'static,
) -> tokio::task::JoinHandle<()> {
    spawn_relay_grant_renewal_with_clock(
        client,
        bridge_url,
        gate_cookie,
        target,
        bearer_token,
        persist,
        now_unix,
        neha_p2p::sleep::sleep_until_wall_clock,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_relay_grant_renewal_with_clock<F, Fut>(
    client: Weak<P2pClient>,
    bridge_url: String,
    gate_cookie: String,
    mut target: DirectTarget,
    bearer_token: String,
    persist: impl Fn(&DirectTarget) -> Result<()> + Send + Sync + 'static,
    now_secs: impl Fn() -> u64 + Send + 'static,
    sleep_until: F,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(u64) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut retry_at = None;
        loop {
            let Some(grant) = relay_grant(target.relay_token.as_deref()) else {
                return;
            };
            let now = now_secs();
            let due_at = grant.exp.saturating_sub(GRANT_RENEW_MARGIN_SECS);
            let wake_at = retry_at.take().unwrap_or(due_at);
            if now < wake_at {
                sleep_until(wake_at).await;
                continue;
            }
            let Some(current) = client.upgrade() else {
                return;
            };
            match request_grant_renewal(&bridge_url, &gate_cookie, &bearer_token).await {
                Ok(Some(renewed)) if renewed.relay_token.starts_with(PEER_GRANT_PREFIX) => {
                    target.relay_token = Some(renewed.relay_token.clone());
                    if let Err(error) = persist(&target) {
                        tracing::debug!(%error, "the renewed relay grant was not saved");
                    }
                    if let Err(error) =
                        apply_relay_grant(&current, &target, &renewed.relay_token).await
                    {
                        tracing::debug!(%error, "the live bridge kept its previous relay grant");
                    }
                }
                Ok(_) => return,
                Err(error) => {
                    tracing::debug!(%error, "the relay grant was not renewed; retrying later");
                    retry_at = Some(now_secs().saturating_add(GRANT_RENEW_RETRY_SECS));
                }
            }
            drop(current);
        }
    })
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::{
        DirectTarget, EndpointOptions, GRANT_RENEW_MARGIN_SECS, P2pClient, relay_grant_due,
        request_grant_renewal, spawn_relay_grant_renewal_with_clock,
    };
    use neha_p2p::codec::{AdminBootstrapTicket, PeerGrant};
    use neha_p2p::identity::P2pIdentity;

    const NOW: u64 = 1_800_000_000;
    const DAY: u64 = 24 * 60 * 60;

    /// A relay grant the Space signs, expiring at `exp`.
    fn grant(exp: u64) -> String {
        PeerGrant::issue_until(&P2pIdentity::from_bytes([7; 32]).secret_key(), exp, [1; 16])
            .encode_token()
    }

    #[test]
    fn only_a_grant_close_to_expiry_is_due() {
        let fresh = grant(NOW + 30 * DAY);
        assert_eq!(relay_grant_due(Some(&fresh), NOW), None);
        assert_eq!(
            relay_grant_due(Some(&grant(NOW + GRANT_RENEW_MARGIN_SECS)), NOW),
            None
        );

        let due = relay_grant_due(Some(&grant(NOW + GRANT_RENEW_MARGIN_SECS - 1)), NOW).unwrap();
        assert_eq!(due.exp, NOW + GRANT_RENEW_MARGIN_SECS - 1);
        // An already expired grant is renewed too, and surrounding space is ignored.
        let expired = relay_grant_due(Some(&format!("  {}  ", grant(NOW - 1))), NOW);
        assert!(expired.is_some());
        // A static relay token, a bootstrap ticket, or damaged text is left alone.
        let bootstrap =
            AdminBootstrapTicket::issue(&P2pIdentity::from_bytes([7; 32]).secret_key(), NOW)
                .encode_token();
        assert_eq!(relay_grant_due(Some("relay-static-token"), NOW), None);
        assert_eq!(relay_grant_due(Some(&bootstrap), NOW), None);
        assert_eq!(relay_grant_due(Some("neha-grant/1:abc"), NOW), None);
        assert_eq!(relay_grant_due(Some(""), NOW), None);
        assert_eq!(relay_grant_due(None, NOW), None);
    }

    /// A Space that answers every renewal request the same way and remembers
    /// what each request carried.
    #[derive(Clone)]
    struct RenewingSpace {
        answer: std::sync::Arc<(reqwest::StatusCode, serde_json::Value)>,
        seen: std::sync::Arc<std::sync::Mutex<Vec<(String, String, String)>>>,
    }

    async fn renew(
        axum::extract::State(space): axum::extract::State<RenewingSpace>,
        headers: axum::http::HeaderMap,
        body: String,
    ) -> (reqwest::StatusCode, axum::Json<serde_json::Value>) {
        let header = |name: &str| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_owned()
        };
        space
            .seen
            .lock()
            .unwrap()
            .push((header("cookie"), header("authorization"), body));
        let (status, answer) = space.answer.as_ref().clone();
        (status, axum::Json(answer))
    }

    async fn renewing_space(
        answer: (reqwest::StatusCode, serde_json::Value),
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<(String, String, String)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = axum::Router::new()
            .route("/api/host/direct/renew-grant", axum::routing::post(renew))
            .with_state(RenewingSpace {
                answer: std::sync::Arc::new(answer),
                seen: std::sync::Arc::clone(&seen),
            });
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (base, seen, server)
    }

    #[tokio::test]
    async fn a_renewal_carries_the_gate_and_the_credential_only_to_the_bridge() {
        let token = grant(30 * DAY);
        let (base, seen, server) = renewing_space((
            reqwest::StatusCode::OK,
            serde_json::json!({"relay_token": token, "expires_at": NOW + 30 * DAY}),
        ))
        .await;
        let renewed =
            request_grant_renewal(&base, "_neha_bridge_gate=gate-secret", "computer-token")
                .await
                .unwrap()
                .expect("a signed-ticket relay answers with a grant");
        assert_eq!(renewed.relay_token, token);
        assert_eq!(renewed.expires_at, NOW + 30 * DAY);
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            [(
                "_neha_bridge_gate=gate-secret".to_owned(),
                "Bearer computer-token".to_owned(),
                "{}".to_owned(),
            )]
        );
        server.abort();
    }

    #[tokio::test]
    async fn a_relay_without_signed_tickets_or_a_refusal_needs_no_new_grant() {
        let (base, _, server) =
            renewing_space((reqwest::StatusCode::NO_CONTENT, serde_json::Value::Null)).await;
        assert!(
            request_grant_renewal(&base, "_neha_bridge_gate=gate-secret", "computer-token")
                .await
                .unwrap()
                .is_none()
        );
        server.abort();

        let (base, _, server) = renewing_space((
            reqwest::StatusCode::FORBIDDEN,
            serde_json::json!({"code": "forbidden", "message": "not a direct peer"}),
        ))
        .await;
        let error = request_grant_renewal(&base, "_neha_bridge_gate=gate-secret", "computer-token")
            .await
            .expect_err("a refusal is not a grant");
        assert!(format!("{error:#}").contains("(403"), "{error:#}");
        server.abort();
    }

    #[tokio::test]
    async fn a_running_bridge_renews_when_the_calendar_crosses_the_margin() {
        let now = NOW;
        let old = PeerGrant::issue_until(
            &P2pIdentity::from_bytes([7; 32]).secret_key(),
            now + GRANT_RENEW_MARGIN_SECS + 3,
            [2; 16],
        )
        .encode_token();
        let fresh_exp = now + 30 * DAY;
        let fresh = grant(fresh_exp);
        let (base, seen, server) = renewing_space((
            reqwest::StatusCode::OK,
            serde_json::json!({"relay_token": fresh, "expires_at": fresh_exp}),
        ))
        .await;
        let client = Arc::new(
            P2pClient::start(
                &P2pIdentity::from_bytes([9; 32]),
                EndpointOptions::loopback(),
            )
            .await
            .unwrap(),
        );
        let target = DirectTarget {
            endpoint_id: "target".to_owned(),
            hints: Vec::new(),
            relay_url: None,
            ca_sha256: None,
            qad_port: None,
            relay_token: Some(old),
            cookie_name: None,
            space_id: None,
            space_address: None,
            space_name: None,
        };
        let (clock_tx, clock_rx) = tokio::sync::watch::channel(now);
        let (slept_tx, mut slept_rx) = tokio::sync::mpsc::unbounded_channel();
        let renewed = Arc::new(Mutex::new(None::<String>));
        let changed = Arc::new(tokio::sync::Notify::new());
        let saved = Arc::clone(&renewed);
        let wake = Arc::clone(&changed);
        let now_clock = clock_rx.clone();
        let task = spawn_relay_grant_renewal_with_clock(
            Arc::downgrade(&client),
            base,
            "_neha_bridge_gate=gate-secret".to_owned(),
            target,
            "session-token".to_owned(),
            move |updated| {
                *saved.lock().unwrap() = updated.relay_token.clone();
                wake.notify_one();
                Ok(())
            },
            move || *now_clock.borrow(),
            move |wake_at| {
                let mut rx = clock_rx.clone();
                let slept_tx = slept_tx.clone();
                async move {
                    let _ = slept_tx.send(wake_at);
                    let _ = rx.wait_for(|current| *current >= wake_at).await;
                }
            },
        );
        let first_wake = tokio::time::timeout(Duration::from_secs(5), slept_rx.recv())
            .await
            .expect("the renewal loop schedules a wait before the margin")
            .expect("a scheduled wake timestamp");
        assert_eq!(first_wake, now + 3);
        assert!(
            seen.lock().unwrap().is_empty(),
            "the bridge does not renew before the calendar crosses the margin"
        );

        clock_tx.send_replace(now + 3);
        tokio::time::timeout(Duration::from_secs(5), changed.notified())
            .await
            .expect("the renewal threshold wakes the running bridge");
        assert_eq!(renewed.lock().unwrap().as_deref(), Some(fresh.as_str()));
        assert_eq!(seen.lock().unwrap().len(), 1);
        let next_wake = tokio::time::timeout(Duration::from_secs(5), slept_rx.recv())
            .await
            .expect("the renewal loop reschedules for the fresh grant")
            .expect("a rescheduled wake timestamp");
        assert_eq!(next_wake, fresh_exp - GRANT_RENEW_MARGIN_SECS);
        task.abort();
        client.close().await;
        server.abort();
    }
}
