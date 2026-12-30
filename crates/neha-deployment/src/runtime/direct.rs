//! The deployment's self-hosted direct-access runtime.
//!
//! `neha serve --direct` starts one iroh endpoint for a Local single-Space
//! deployment, serves paired Client and Remote Local Computer traffic through
//! the same deployment router, and hands out one-time connect codes through the
//! Host API. Pairing codes are minted only for the Space Owner; a successful
//! pair records a `p2p_peers` row and, for a Client, issues its Host Session.
//!
//! The runtime also keeps its own relay grant fresh while a signed-ticket
//! relay is configured, and mirrors the Space's active peers into the
//! endpoint's admission gate, woken by the Space instead of polling it.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::FutureExt as _;
use futures_util::future::BoxFuture;
use neha::id::Id;
use neha_host::control_plane::direct::{
    DirectAccess, DirectPairCode, DirectPairFuture, DirectPairKind, DirectPairPhase,
    DirectPairStateFuture, DirectPairStatus, DirectRelayGrant, DirectRenewFuture,
};
use neha_host::control_plane::routes::{HostApiError, HostAuthed};
use neha_host::store::HostAccount;
use neha_host::types::HostingError;
use neha_net::peer::PeerTransport;
use neha_p2p::codec::{
    AdminBootstrapTicket, ConnectCodeOptions, ConnectCodeV1, PEER_GRANT_TTL_SECS, PeerGrant,
    verify_pair_token,
};
use neha_p2p::hints::filter_hints_current;
use neha_p2p::proxy::{ProxyEnv, proxy_for_target};
use neha_p2p::sleep::sleep_until_wall_clock;
use neha_p2p::{
    ALPN_COMPUTER, ALPN_HTTP, ALPN_PAIR, AdmissionGate, EndpointId, EndpointOptions, P2pIdentity,
    P2pServer, PairHandler, RelayUrl, pair_handler, relay_entry,
};
use neha_record::store::{P2pPeer, P2pPeerKind};
use neha_space::config::DeploymentMode;
use neha_space::server::direct_peers_notify;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::DeploymentRuntime;
use super::space_routes::SpaceState;

/// The longest one direct pairing code may live.
const CODE_TTL_SECS: u64 = 600;
/// The most live pairing codes one process keeps.
const MAX_WINDOWS: usize = 32;
/// The most live pairing codes one owner keeps.
const MAX_WINDOWS_PER_OWNER: usize = 8;
/// How long an expired pairing code stays readable as `expired` for the
/// Account that minted it, before it is dropped and answers `404`.
const EXPIRED_WINDOW_RETENTION_SECS: u64 = CODE_TTL_SECS;
/// The slow fallback refresh of the active-peer admission set. The Space
/// notifies the runtime of every change, so this only covers a lost wakeup.
const REFRESH_FALLBACK: Duration = Duration::from_secs(10);
/// How soon the admission refresh retries while the Space is not serving
/// yet. This reads the runtime's in-memory Space map, not the database.
const REFRESH_RETRY: Duration = Duration::from_secs(1);

/// The relay a direct endpoint uses, as parsed from `--direct-relay`.
#[derive(Clone)]
pub struct DirectOptions {
    /// The self-hosted HTTPS relay origin.
    pub relay_url: Option<String>,
    /// A static relay token, when the relay runs in `token` mode.
    pub relay_token: Option<String>,
    /// The SHA-256 of the relay's CA certificate, when it is not publicly trusted.
    pub ca_sha256: Option<[u8; 32]>,
    /// The relay's QUIC address discovery port.
    pub qad_port: Option<u16>,
}

impl std::fmt::Debug for DirectOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DirectOptions")
            .field("relay_url", &self.relay_url)
            .field(
                "relay_token",
                &self.relay_token.as_ref().map(|_| "<redacted>"),
            )
            .field("ca_sha256", &self.ca_sha256.as_ref().map(|_| "<redacted>"))
            .field("qad_port", &self.qad_port)
            .finish()
    }
}

impl DirectOptions {
    /// Pure-LAN options (no relay).
    #[must_use]
    pub fn lan() -> Self {
        Self {
            relay_url: None,
            relay_token: None,
            ca_sha256: None,
            qad_port: None,
        }
    }
}

/// The non-secret direct profile a paired peer receives.
#[derive(Clone)]
struct DirectInfo {
    endpoint_id: String,
    hints: Vec<SocketAddr>,
    relay_url: Option<String>,
    ca_sha256: Option<[u8; 32]>,
    qad_port: Option<u16>,
    signed_ticket_relay: bool,
    relay_static_token: Option<String>,
}

/// One live or spent pairing window.
struct Window {
    kind: DirectPairKind,
    owner_account: Id,
    expires_at: u64,
    /// The opaque handle the owner polls for this window's state.
    pair_id: String,
    /// Set before the asynchronous side effects start, so two different
    /// endpoints cannot both redeem one code and one endpoint can retry.
    used_by: Option<EndpointId>,
    frame_hash: Option<[u8; 32]>,
    response: Option<Vec<u8>>,
}

/// The opaque handle the issuer polls for one pairing window's state.
///
/// It is a keyed digest of the window's secret token under the Space key:
/// sixteen bytes that are unguessable without the key and reveal nothing
/// about the connect code, derived without a second random source in this
/// crate.
fn pair_id_for(identity: &P2pIdentity, token: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"neha-direct-pair-id/1");
    hasher.update(identity.secret_key().to_bytes());
    hasher.update(token);
    URL_SAFE_NO_PAD.encode(&hasher.finalize()[..16])
}

/// Drops the windows that expired long enough ago for their issuer to have
/// seen `expired`; a recently expired window stays readable so the state
/// never skips from `waiting` to `404`.
fn prune_windows(windows: &mut HashMap<[u8; 32], Window>, now: u64) {
    windows.retain(|_, window| {
        window
            .expires_at
            .saturating_add(EXPIRED_WINDOW_RETENTION_SECS)
            > now
    });
}

/// The windows a device can still redeem.
fn live_windows(
    windows: &HashMap<[u8; 32], Window>,
    now: u64,
) -> impl Iterator<Item = &Window> + '_ {
    windows
        .values()
        .filter(move |window| window.expires_at > now)
}

/// Where one window stands for its issuer. The state only moves forward:
/// a completed pairing stays `paired` for as long as the window is readable.
fn window_state(window: &Window, now: u64) -> DirectPairStatus {
    let state = if window.response.is_some() {
        DirectPairPhase::Paired
    } else if now >= window.expires_at {
        DirectPairPhase::Expired
    } else {
        DirectPairPhase::Waiting
    };
    DirectPairStatus {
        state,
        expires_in: window.expires_at.saturating_sub(now),
    }
}

struct Shared {
    windows: Mutex<HashMap<[u8; 32], Window>>,
    access: RwLock<HashMap<[u8; 32], P2pPeerKind>>,
    info: RwLock<Option<DirectInfo>>,
    /// The endpoint's own relay grant, replaced in place by the renewal task.
    relay_grant: watch::Sender<Option<PeerGrant>>,
}

/// One running direct-access endpoint.
pub struct DirectRuntime {
    hosting: Weak<DeploymentRuntime>,
    identity: P2pIdentity,
    server: Mutex<Option<Arc<P2pServer>>>,
    shared: Arc<Shared>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    profile_path: std::path::PathBuf,
    peer_origin: String,
    internal_origin: String,
}

#[derive(Deserialize)]
struct PairRequest {
    #[serde(default)]
    version: Option<u8>,
    kind: String,
    code: String,
    device_name: String,
    #[serde(default)]
    credential: Option<String>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
}

/// How long one direct endpoint's relay grant lives and when it is replaced.
#[derive(Clone, Copy)]
struct RenewSchedule {
    /// The lifetime of one grant.
    ttl: Duration,
    /// How long before expiry the next grant replaces the current one.
    lead: Duration,
    /// How long to wait before retrying a replacement that failed.
    retry: Duration,
}

impl RenewSchedule {
    /// Thirty-day grants, replaced ten days before they stop being accepted;
    /// a failed replacement is retried after an hour.
    const fn production() -> Self {
        Self {
            ttl: Duration::from_secs(PEER_GRANT_TTL_SECS),
            lead: Duration::from_secs(10 * 24 * 60 * 60),
            retry: Duration::from_secs(60 * 60),
        }
    }
}

/// The wall-clock instant, in Unix seconds, at which a grant expiring at
/// `expires_at` is replaced: `lead` before it stops being accepted.
fn renewal_deadline(expires_at: u64, lead: Duration) -> u64 {
    expires_at.saturating_sub(lead.as_secs())
}

/// Waits until a Unix-seconds deadline.
///
/// Production waits in wall-clock slices of at most 30 seconds, so a laptop
/// that slept cannot delay the renewal; tests inject their own clock.
type WaitUntil = Arc<dyn Fn(u64) -> BoxFuture<'static, ()> + Send + Sync>;

fn wall_clock_wait() -> WaitUntil {
    Arc::new(|deadline| sleep_until_wall_clock(deadline).boxed())
}

/// Replaces the endpoint's own relay credential with a fresh grant.
///
/// The relay entry is updated in place: the endpoint, its addresses, and every
/// open connection stay as they are. `Err` once the endpoint is closed.
async fn install_relay_grant(
    server: &P2pServer,
    relay: &RelayUrl,
    qad_port: Option<u16>,
    grant: &PeerGrant,
) -> Result<(), String> {
    server
        .endpoint()
        .insert_relay(
            relay.clone(),
            Arc::new(relay_entry(
                relay.clone(),
                qad_port,
                Some(grant.encode_token()),
            )),
        )
        .await
        .map(|_| ())
        .ok_or_else(|| "the direct endpoint is closed".to_owned())
}

/// Keeps one endpoint's relay grant fresh for as long as the endpoint runs.
///
/// Each wake installs a grant expiring `ttl` from now and schedules the next
/// wake from the new expiry, so a healthy endpoint always holds a grant with
/// at least `lead` left. A failed installation is logged and retried after
/// `retry`; the task ends when the endpoint is gone.
async fn renew_relay_grant(
    server: Weak<P2pServer>,
    identity: P2pIdentity,
    relay: RelayUrl,
    qad_port: Option<u16>,
    schedule: RenewSchedule,
    wait: WaitUntil,
    installed: watch::Sender<Option<PeerGrant>>,
) {
    let Some(current) = installed.borrow().clone() else {
        return;
    };
    let mut expires_at = current.exp;
    loop {
        wait(renewal_deadline(expires_at, schedule.lead)).await;
        let Some(server) = server.upgrade() else {
            return;
        };
        let grant = PeerGrant::issue_until(
            &identity.secret_key(),
            unix_now().saturating_add(schedule.ttl.as_secs()),
            PeerGrant::random_nonce(),
        );
        match install_relay_grant(&server, &relay, qad_port, &grant).await {
            Ok(()) => {
                tracing::info!(
                    target: "neha::direct",
                    expires_at = grant.exp,
                    "the direct relay grant was renewed in place"
                );
                expires_at = grant.exp;
                installed.send_replace(Some(grant));
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::direct",
                    %error,
                    "the direct relay grant could not be renewed; retrying later"
                );
                wait(unix_now().saturating_add(schedule.retry.as_secs())).await;
            }
        }
    }
}

/// The proxy a direct endpoint uses to reach its relay, honouring `NO_PROXY`.
///
/// The relay is always HTTPS on the port its URL names, 443 by default, which
/// is exactly how the CLI and the FFI client resolve it: one machine's proxy
/// settings apply to the serving side too. A loopback or excluded relay is
/// reached directly.
fn relay_proxy_url(relay_url: &str, env: &ProxyEnv) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(relay_url).ok()?;
    let host = url.host_str()?;
    let port = url.port_or_known_default().unwrap_or(443);
    proxy_for_target(true, host, port, env)
}

/// The active-peer set the admission mirror is refreshed from; `None` while
/// the Local Space is not serving or cannot be read.
type ActivePeersSource = Arc<dyn Fn() -> BoxFuture<'static, Option<Vec<P2pPeer>>> + Send + Sync>;

fn space_active_peers(hosting: Weak<DeploymentRuntime>) -> ActivePeersSource {
    Arc::new(move || {
        let hosting = hosting.clone();
        async move {
            let hosting = hosting.upgrade()?;
            let space = hosting.local_space_server().await;
            space?.direct_active_peers().await.ok()
        }
        .boxed()
    })
}

/// Replaces the admission mirror with `peers` and closes the connections of
/// every peer whose authority ended or changed kind.
fn apply_active_peers(
    shared: &Shared,
    server: &P2pServer,
    peers: impl IntoIterator<Item = P2pPeer>,
) {
    let mut next: HashMap<[u8; 32], P2pPeerKind> = HashMap::new();
    for peer in peers {
        if let Some(id) = endpoint_from_label(&peer.peer_endpoint_id)
            && peer.is_active()
        {
            next.insert(*id.as_bytes(), peer.kind);
        }
    }
    let removed = {
        let Ok(mut access) = shared.access.write() else {
            return;
        };
        let previous = std::mem::take(&mut *access);
        let mut removed = Vec::new();
        for (key, kind) in previous {
            if next.get(&key) != Some(&kind) {
                removed.push(key);
            }
        }
        *access = next;
        removed
    };
    for key in removed {
        if let Ok(id) = EndpointId::from_bytes(&key) {
            server.kick(id);
        }
    }
}

/// Mirrors the Space's active peers into the admission gate.
///
/// The loop reads and applies the peers once, then waits for the Space to
/// report a change or for the slow fallback. Interest in the notification is
/// registered before the read, so a revocation that lands mid-read still wakes
/// the next wait instead of waiting for the fallback.
async fn refresh_access(shared: Arc<Shared>, server: Weak<P2pServer>, source: ActivePeersSource) {
    let notify = direct_peers_notify();
    loop {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let applied = match (server.upgrade(), source().await) {
            (Some(server), Some(peers)) => {
                apply_active_peers(&shared, &server, peers);
                true
            }
            (None, _) => return,
            (Some(_), None) => false,
        };
        if !applied {
            tokio::time::sleep(REFRESH_RETRY).await;
            continue;
        }
        tokio::select! {
            _ = &mut notified => {}
            _ = tokio::time::sleep(REFRESH_FALLBACK) => {}
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn endpoint_label(id: EndpointId) -> String {
    URL_SAFE_NO_PAD.encode(id.as_bytes())
}

fn endpoint_from_label(label: &str) -> Option<EndpointId> {
    let bytes = URL_SAFE_NO_PAD.decode(label).ok()?;
    let bytes: [u8; 32] = bytes.try_into().ok()?;
    EndpointId::from_bytes(&bytes).ok()
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn error_frame(message: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({"version": 1, "ok": false, "error": message}))
        .unwrap_or_else(|_| b"{\"version\":1,\"ok\":false,\"error\":\"pairing failed\"}".to_vec())
}

fn release_reservation(shared: &Shared, token: &[u8; 32], peer: EndpointId) {
    if let Ok(mut windows) = shared.windows.lock()
        && let Some(window) = windows.get_mut(token)
        && window.used_by == Some(peer)
        && window.response.is_none()
    {
        window.used_by = None;
        window.frame_hash = None;
    }
}

/// Whether an admitted peer kind may use one non-pair ALPN.
fn admits_alpn(alpn: &[u8], kind: P2pPeerKind) -> bool {
    match alpn {
        ALPN_HTTP => kind == P2pPeerKind::Client,
        ALPN_COMPUTER => kind == P2pPeerKind::Computer,
        _ => false,
    }
}

impl DirectRuntime {
    /// Starts the direct endpoint for one Local single-Space deployment.
    pub async fn start(
        hosting: &Arc<DeploymentRuntime>,
        options: DirectOptions,
    ) -> Result<Arc<Self>, HostingError> {
        Self::start_inner(
            hosting,
            options,
            RenewSchedule::production(),
            wall_clock_wait(),
        )
        .await
    }

    async fn start_inner(
        hosting: &Arc<DeploymentRuntime>,
        options: DirectOptions,
        renew_schedule: RenewSchedule,
        renew_wait: WaitUntil,
    ) -> Result<Arc<Self>, HostingError> {
        if hosting.cp.proxy.deployment() != DeploymentMode::Local || hosting.cp.config.multi_space {
            return Err(HostingError::Unavailable(
                "direct access is only available to a Local single-Space deployment".to_owned(),
            ));
        }
        let root = hosting.cp.config.root.clone();
        let identity =
            P2pIdentity::load_or_create(&root.join("host").join("p2p.key")).map_err(|error| {
                HostingError::Unavailable(format!("the direct identity cannot be loaded: {error}"))
            })?;
        let relay_url = options
            .relay_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(|url| url.trim_end_matches('/').to_owned());
        if options.relay_token.is_some() && relay_url.is_none() {
            return Err(HostingError::Unavailable(
                "a direct relay token needs a direct relay URL".to_owned(),
            ));
        }
        if options.ca_sha256.is_some() && relay_url.is_none() {
            return Err(HostingError::Unavailable(
                "a direct CA pin needs a direct relay URL".to_owned(),
            ));
        }
        if let Some(url) = &relay_url
            && !url.starts_with("https://")
        {
            return Err(HostingError::Unavailable(
                "the direct relay URL must be an https origin".to_owned(),
            ));
        }
        let saved_port = {
            let path = root.join("host").join("p2p.port");
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.trim().parse::<u16>().ok())
                .filter(|port| *port != 0)
                .filter(|port| {
                    // Keep the saved port only when this machine can bind it;
                    // a stale port falls back to an OS-chosen one.
                    std::net::UdpSocket::bind(("0.0.0.0", *port)).is_ok()
                })
        };
        let now = unix_now();
        let mut relays = Vec::new();
        let mut ca_tls_config = None;
        let signed_ticket_relay = relay_url.is_some() && options.relay_token.is_none();
        let mut relay = None;
        let mut server_grant = None;
        if let Some(url) = &relay_url {
            let parsed = url.parse::<RelayUrl>().map_err(|_| {
                HostingError::Unavailable(
                    "the direct relay URL is not a valid relay origin".to_owned(),
                )
            })?;
            let auth_token = if let Some(token) = &options.relay_token {
                Some(token.clone())
            } else {
                let grant = PeerGrant::issue(&identity.secret_key(), now);
                server_grant = Some(grant.clone());
                Some(grant.encode_token())
            };
            relays.push(relay_entry(parsed.clone(), options.qad_port, auth_token));
            if let Some(pin) = options.ca_sha256 {
                let host = reqwest::Url::parse(url)
                    .ok()
                    .and_then(|url| url.host_str().map(str::to_owned))
                    .ok_or_else(|| {
                        HostingError::Unavailable("the direct relay URL has no host".to_owned())
                    })?;
                ca_tls_config = Some(neha_p2p::tls::ca_tls_config_from_pins(BTreeMap::from([(
                    host, pin,
                )])));
            }
            relay = Some(parsed);
        }
        let endpoint_options = EndpointOptions {
            relays,
            loopback_only: false,
            bind_port: saved_port,
            strict_pq: true,
            ca_tls_config,
            proxy_url: relay_url
                .as_deref()
                .and_then(|url| relay_proxy_url(url, &ProxyEnv::from_system())),
        };

        let shared = Arc::new(Shared {
            windows: Mutex::new(HashMap::new()),
            access: RwLock::new(HashMap::new()),
            info: RwLock::new(None),
            relay_grant: watch::channel(server_grant).0,
        });
        let admission_shared = Arc::clone(&shared);
        let admission = AdmissionGate::new(move |alpn, peer| {
            let key = *peer.as_bytes();
            match alpn {
                ALPN_HTTP | ALPN_COMPUTER => admission_shared
                    .access
                    .read()
                    .ok()
                    .and_then(|access| access.get(&key).copied())
                    .is_some_and(|kind| admits_alpn(alpn, kind)),
                ALPN_PAIR => {
                    let Ok(mut windows) = admission_shared.windows.lock() else {
                        return false;
                    };
                    let now = unix_now();
                    prune_windows(&mut windows, now);
                    live_windows(&windows, now).next().is_some()
                }
                _ => false,
            }
        });

        let pair_identity = identity.clone();
        let pair_shared = Arc::clone(&shared);
        let pair_hosting = Arc::downgrade(hosting);
        let handler: PairHandler = pair_handler(move |peer, frame| {
            let identity = pair_identity.clone();
            let shared = Arc::clone(&pair_shared);
            let hosting = pair_hosting.clone();
            async move { handle_pair(hosting, identity, shared, peer, frame).await }
        });

        let internal_origin = hosting.cp.public_origin();
        let peer_origin = format!("https://{}.p2p.neha.invalid", identity.slug16());
        // Client devices reach the whole deployment through `neha-http/1`; a
        // Remote Local Computer's `neha-computer/1` streams stay behind the
        // Computer-channel path whitelist.
        let http_app = hosting.peer_router(&internal_origin, &peer_origin);
        let computer_app = hosting.computer_peer_router(&internal_origin, &peer_origin);
        let server = P2pServer::start_routed(
            &identity,
            endpoint_options,
            http_app,
            computer_app,
            admission,
            Some(handler),
        )
        .await
        .map_err(|error| {
            HostingError::Unavailable(format!("direct access could not start: {error}"))
        })?;
        if let Some(port) = server.addr().ip_addrs().next().map(SocketAddr::port)
            && saved_port != Some(port)
        {
            let path = root.join("host").join("p2p.port");
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, format!("{port}\n"));
        }
        let hints = filter_hints_current(server.addr())
            .await
            .ip_addrs()
            .copied()
            .collect::<Vec<_>>();
        let info = DirectInfo {
            endpoint_id: endpoint_label(identity.endpoint_id()),
            hints,
            relay_url: relay_url.clone(),
            ca_sha256: options.ca_sha256,
            qad_port: options.qad_port,
            signed_ticket_relay,
            relay_static_token: options.relay_token,
        };
        if let Ok(mut slot) = shared.info.write() {
            *slot = Some(info);
        }
        let server = Arc::new(server);
        let profile_path = root.join("host").join("p2p.json");
        let runtime = Arc::new(Self {
            hosting: Arc::downgrade(hosting),
            identity,
            server: Mutex::new(Some(Arc::clone(&server))),
            shared,
            tasks: Mutex::new(Vec::new()),
            profile_path,
            peer_origin: peer_origin.clone(),
            internal_origin: internal_origin.clone(),
        });
        runtime.write_profile();
        hosting
            .cp
            .set_direct_access(Arc::clone(&runtime) as Arc<dyn DirectAccess>);
        {
            let Ok(mut tasks) = runtime.tasks.lock() else {
                return Ok(runtime);
            };
            tasks.push(tokio::spawn(refresh_access(
                Arc::clone(&runtime.shared),
                Arc::downgrade(&server),
                space_active_peers(Arc::downgrade(hosting)),
            )));
            // A static relay token never changes; only a signed-ticket relay
            // holds a grant that must be renewed before it expires.
            if let Some(relay) = relay
                && signed_ticket_relay
            {
                tasks.push(tokio::spawn(renew_relay_grant(
                    Arc::downgrade(&server),
                    runtime.identity.clone(),
                    relay,
                    options.qad_port,
                    renew_schedule,
                    renew_wait,
                    runtime.shared.relay_grant.clone(),
                )));
            }
        }
        Ok(runtime)
    }

    fn write_profile(&self) {
        let Some(info) = self.shared.info.read().ok().and_then(|slot| slot.clone()) else {
            return;
        };
        let profile = json!({
            "version": 1,
            "endpoint_id": info.endpoint_id,
            "slug16": self.identity.slug16(),
            "hints": info.hints.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "relay_url": info.relay_url,
            "ca_sha256": info.ca_sha256.map(|pin| hex(&pin)),
            "qad_port": info.qad_port,
            "peer_origin": self.peer_origin,
            "origin": self.internal_origin,
            "updated_at": unix_now(),
        });
        let Some(parent) = self.profile_path.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        let temp = parent.join(".p2p.json.tmp");
        let Ok(bytes) = serde_json::to_vec_pretty(&profile) else {
            return;
        };
        if std::fs::write(&temp, bytes).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
            }
            let _ = std::fs::rename(&temp, &self.profile_path);
        }
    }

    /// The 16-character peer host label this Space advertises.
    #[must_use]
    pub fn slug16(&self) -> String {
        self.identity.slug16()
    }

    /// Stops the endpoint and removes it from the Control Plane.
    pub async fn shutdown(&self) {
        if let Some(hosting) = self.hosting.upgrade() {
            hosting.cp.clear_direct_access();
        }
        let _ = std::fs::remove_file(&self.profile_path);
        let tasks = self
            .tasks
            .lock()
            .ok()
            .map(|mut tasks| std::mem::take(&mut *tasks))
            .unwrap_or_default();
        for task in tasks {
            task.abort();
            let _ = task.await;
        }
        let server = self.server.lock().ok().and_then(|mut slot| slot.take());
        if let Some(server) = server {
            match Arc::try_unwrap(server) {
                Ok(server) => {
                    let _ = server.shutdown().await;
                }
                Err(server) => {
                    server.endpoint().close().await;
                }
            }
        }
    }

    async fn issue_code_inner(
        &self,
        account: Id,
        kind: DirectPairKind,
    ) -> Result<DirectPairCode, String> {
        let hosting = self
            .hosting
            .upgrade()
            .ok_or_else(|| "the deployment is shutting down".to_owned())?;
        // Only the Local Space Owner may mint a direct code. The Space Owner
        // account id differs from the Host account id, so the ownership check
        // uses the Host store's Space record.
        let owned = hosting
            .cp
            .spaces()
            .spaces_for_owner(account)
            .await
            .map_err(|error| error.to_string())?;
        if owned.is_empty() {
            return Err("only the Space Owner can pair a device with direct access".to_owned());
        }
        let now = unix_now();
        // Refresh the LAN/Tailscale hints before minting a new code so a DHCP
        // or Wi-Fi change is reflected without restarting the Space.
        if let Some(server) = self.server.lock().ok().and_then(|slot| slot.clone()) {
            let hints: Vec<SocketAddr> = filter_hints_current(server.addr())
                .await
                .ip_addrs()
                .copied()
                .collect();
            if let Ok(mut slot) = self.shared.info.write()
                && let Some(info) = slot.as_mut()
            {
                info.hints = hints;
            }
        }
        let info = self
            .shared
            .info
            .read()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| "direct access is starting".to_owned())?;
        let code = ConnectCodeV1::issue(
            &self.identity,
            ConnectCodeOptions {
                computer_pair: kind == DirectPairKind::Computer,
                ttl_secs: CODE_TTL_SECS,
                hints: info.hints.clone(),
                relay_url: info.relay_url.clone(),
                ca_sha256: info.ca_sha256,
                qad_port: info.qad_port,
                bootstrap_ticket: info
                    .signed_ticket_relay
                    .then(|| AdminBootstrapTicket::issue(&self.identity.secret_key(), now)),
            },
            now,
        )
        .map_err(|error| error.to_string())?;
        let mut windows = self
            .shared
            .windows
            .lock()
            .map_err(|_| "the direct pairing window is unavailable".to_owned())?;
        prune_windows(&mut windows, now);
        if live_windows(&windows, now).count() >= MAX_WINDOWS {
            return Err("too many active direct pairing codes; wait for one to expire".to_owned());
        }
        if live_windows(&windows, now)
            .filter(|window| window.owner_account == account)
            .count()
            >= MAX_WINDOWS_PER_OWNER
        {
            return Err("too many active direct pairing codes; wait for one to expire".to_owned());
        }
        let pair_id = pair_id_for(&self.identity, &code.token);
        windows.insert(
            code.token,
            Window {
                kind,
                owner_account: account,
                expires_at: code.expires_at,
                pair_id: pair_id.clone(),
                used_by: None,
                frame_hash: None,
                response: None,
            },
        );
        let expires_in = code.expires_at.saturating_sub(now);
        let encoded = code.encode().map_err(|error| error.to_string())?;
        Ok(DirectPairCode {
            code: encoded,
            expires_in,
            pair_id,
        })
    }

    fn pair_state_inner(
        &self,
        account: Id,
        pair_id: &str,
    ) -> Result<Option<DirectPairStatus>, String> {
        let mut windows = self
            .shared
            .windows
            .lock()
            .map_err(|_| "the direct pairing window is unavailable".to_owned())?;
        let now = unix_now();
        // Only long-expired windows go; a recently expired one must still
        // answer `expired` to the Account that minted it.
        prune_windows(&mut windows, now);
        Ok(windows
            .values()
            .find(|window| window.owner_account == account && window.pair_id == pair_id)
            .map(|window| window_state(window, now)))
    }

    fn renew_grant_inner(&self) -> Result<Option<DirectRelayGrant>, String> {
        let info = self
            .shared
            .info
            .read()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| "direct access is starting".to_owned())?;
        if !info.signed_ticket_relay {
            return Ok(None);
        }
        let grant = PeerGrant::issue(&self.identity.secret_key(), unix_now());
        Ok(Some(DirectRelayGrant {
            relay_token: grant.encode_token(),
            expires_at: grant.exp,
        }))
    }
}

impl DirectAccess for DirectRuntime {
    fn issue_code<'a>(&'a self, account: Id, kind: DirectPairKind) -> DirectPairFuture<'a> {
        Box::pin(async move { self.issue_code_inner(account, kind).await })
    }

    fn pair_state<'a>(&'a self, account: Id, pair_id: &'a str) -> DirectPairStateFuture<'a> {
        Box::pin(async move { self.pair_state_inner(account, pair_id) })
    }

    fn renew_grant(&self) -> DirectRenewFuture<'_> {
        Box::pin(async move { self.renew_grant_inner() })
    }
}

/// The refusal a device gets when it is not an active peer of this Space.
const NOT_PAIRED: &str = "this device is not paired with direct access";

/// One paired device's identity, proven on the request that carries it.
///
/// The request must have arrived over the direct transport, the peer must be
/// an active row of the Local Space's `p2p_peers`, and the caller must
/// authenticate as the identity that row was paired for: the Host Session of
/// a Client row, or the machine credential of a Computer row. It is the
/// route's first extractor, so a refusal never depends on the body.
pub(super) struct DirectPeerAuth {
    /// The peer's endpoint key.
    pub(super) endpoint: EndpointId,
}

impl FromRequestParts<SpaceState> for DirectPeerAuth {
    type Rejection = HostApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &SpaceState,
    ) -> Result<Self, Self::Rejection> {
        let hosting = state
            .1
            .upgrade()
            .ok_or_else(|| HostApiError::service_unavailable("the deployment is shutting down"))?;
        let Some(transport) = parts.extensions.get::<PeerTransport>() else {
            return Err(HostApiError::forbidden(
                "this route answers only over a direct connection",
            ));
        };
        let endpoint = transport.endpoint_id();
        let endpoint =
            EndpointId::from_bytes(&endpoint).map_err(|_| HostApiError::forbidden(NOT_PAIRED))?;
        let label = endpoint_label(endpoint);
        let Some(space) = hosting.local_space_server().await else {
            return Err(HostApiError::forbidden(NOT_PAIRED));
        };
        let peers = space.direct_active_peers().await.map_err(|error| {
            HostApiError::from(HostingError::Unavailable(format!(
                "the direct peers could not be read: {}",
                error.message()
            )))
        })?;
        let Some(peer) = peers
            .into_iter()
            .find(|peer| peer.peer_endpoint_id == label && peer.is_active())
        else {
            return Err(HostApiError::forbidden(NOT_PAIRED));
        };
        match peer.kind {
            P2pPeerKind::Client => {
                let authed = HostAuthed::from_request_parts(parts, state).await?;
                if peer.session_id != Some(authed.session.id) {
                    return Err(HostApiError::forbidden(
                        "this Host Session did not pair this device",
                    ));
                }
            }
            P2pPeerKind::Computer => {
                let credential = neha_net::credentials::request_credential(&parts.headers)
                    .ok()
                    .flatten()
                    .ok_or_else(|| HostApiError::unauthorized("a Computer token is required"))?;
                let computer = space
                    .direct_authenticate_computer(credential)
                    .await
                    .map_err(|error| {
                        HostApiError::from(HostingError::Unavailable(format!(
                            "the Computer credential could not be checked: {}",
                            error.message()
                        )))
                    })?
                    .ok_or_else(|| HostApiError::unauthorized("a Computer token is required"))?;
                if peer.computer_id != Some(computer) {
                    return Err(HostApiError::forbidden(
                        "this credential did not pair this device",
                    ));
                }
            }
        }
        Ok(Self { endpoint })
    }
}

enum WindowReservation {
    Proceed { owner_account: Id },
    Cached(Option<Vec<u8>>),
    Refuse(&'static str),
}

/// Reserves one pairing window for one EndpointId and frame.
///
/// The production pair handler and its tests share this transition, so the
/// single-use, idempotent-retry and device-kind rules have one implementation.
fn reserve_window(
    shared: &Shared,
    token: &[u8; 32],
    peer: EndpointId,
    frame_hash: [u8; 32],
    kind: DirectPairKind,
    now: u64,
) -> WindowReservation {
    let Ok(mut windows) = shared.windows.lock() else {
        return WindowReservation::Refuse("the direct pairing window is unavailable");
    };
    prune_windows(&mut windows, now);
    let Some(window) = windows.get_mut(token) else {
        return WindowReservation::Refuse("the pairing code is not valid or has expired");
    };
    // A window that lapsed stays readable as `expired` for its issuer, but
    // can no longer be redeemed.
    if window.expires_at <= now {
        return WindowReservation::Refuse("the pairing code is not valid or has expired");
    }
    if window.kind != kind {
        return WindowReservation::Refuse("the pairing code is for a different device kind");
    }
    if let Some(used_by) = window.used_by {
        if used_by == peer && window.frame_hash == Some(frame_hash) {
            return WindowReservation::Cached(window.response.clone());
        }
        return WindowReservation::Refuse("this pairing code was already used");
    }
    window.used_by = Some(peer);
    window.frame_hash = Some(frame_hash);
    WindowReservation::Proceed {
        owner_account: window.owner_account,
    }
}

async fn handle_pair(
    hosting: Weak<DeploymentRuntime>,
    identity: P2pIdentity,
    shared: Arc<Shared>,
    peer: EndpointId,
    frame: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let request: PairRequest = match serde_json::from_slice(&frame) {
        Ok(request) => request,
        Err(_) => return Ok(error_frame("the pairing request is not valid")),
    };
    if request.version.is_some_and(|version| version != 1) {
        return Ok(error_frame("the pairing request version is not supported"));
    }
    let code = match ConnectCodeV1::decode(&request.code) {
        Ok(code) => code,
        Err(_) => return Ok(error_frame("the pairing code is not valid or has expired")),
    };
    if code.space_endpoint_id != identity.endpoint_id() {
        return Ok(error_frame("the pairing code belongs to another Space"));
    }
    let now = unix_now();
    if verify_pair_token(&identity, &code, now).is_err() {
        return Ok(error_frame("the pairing code is not valid or has expired"));
    }
    let kind = match request.kind.as_str() {
        "client" if !code.computer_pair => DirectPairKind::Client,
        "computer" if code.computer_pair => DirectPairKind::Computer,
        _ => {
            return Ok(error_frame(
                "the pairing code is for a different device kind",
            ));
        }
    };
    let frame_hash: [u8; 32] = Sha256::digest(&frame).into();

    let owner_account = match reserve_window(&shared, &code.token, peer, frame_hash, kind, now) {
        WindowReservation::Proceed { owner_account } => owner_account,
        WindowReservation::Cached(Some(response)) => return Ok(response),
        WindowReservation::Cached(None) => {
            return Ok(error_frame(
                "pairing is still being completed; retry in a moment",
            ));
        }
        WindowReservation::Refuse(message) => return Ok(error_frame(message)),
    };

    let result = complete_pair(
        hosting,
        &identity,
        &shared,
        peer,
        &request,
        kind,
        owner_account,
        now,
    )
    .await;
    match result {
        Ok(response) => {
            if let Ok(mut windows) = shared.windows.lock()
                && let Some(window) = windows.get_mut(&code.token)
            {
                window.response = Some(response.clone());
            }
            Ok(response)
        }
        Err(message) => {
            release_reservation(&shared, &code.token, peer);
            Ok(error_frame(&message))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn complete_pair(
    hosting: Weak<DeploymentRuntime>,
    identity: &P2pIdentity,
    shared: &Shared,
    peer: EndpointId,
    request: &PairRequest,
    kind: DirectPairKind,
    owner_account: Id,
    now: u64,
) -> Result<Vec<u8>, String> {
    let hosting = hosting
        .upgrade()
        .ok_or_else(|| "the deployment is shutting down".to_owned())?;
    let space = hosting
        .local_space_server()
        .await
        .ok_or_else(|| "the Space is not ready for direct pairing".to_owned())?;
    let label = endpoint_label(peer);
    let info = shared
        .info
        .read()
        .ok()
        .and_then(|slot| slot.clone())
        .ok_or_else(|| "direct access is starting".to_owned())?;
    let mut direct = direct_json(
        identity,
        &info,
        now,
        Some(&hosting.cp.session_cookie_name()),
    );
    match kind {
        DirectPairKind::Client => {
            let device_name = request.device_name.trim();
            if device_name.is_empty() || device_name.chars().count() > 256 {
                return Err("the device name is not usable".to_owned());
            }
            let account: HostAccount = hosting
                .cp
                .accounts()
                .account(owner_account)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "the pairing account is no longer active".to_owned())?;
            let (token, session_id) = hosting
                .cp
                .issue_host_session_with_id(owner_account, "p2p", device_name)
                .await
                .map_err(|error| error.to_string())?;
            if let Err(error) = space
                .direct_pair_client(label, device_name.to_owned(), session_id)
                .await
            {
                let _ = hosting.cp.revoke_session(session_id).await;
                return Err(error.message().to_owned());
            }
            if let Ok(mut access) = shared.access.write() {
                access.insert(*peer.as_bytes(), P2pPeerKind::Client);
            }
            if let Ok(spaces) = hosting.cp.spaces().spaces_for_owner(owner_account).await
                && let Some(space) = spaces.into_iter().next()
            {
                direct["space_id"] = json!(space.id.to_string());
                direct["space_address"] = json!(space.address);
                direct["space_name"] = json!(space.name);
            }
            serde_json::to_vec(&json!({
                "version": 1,
                "ok": true,
                "kind": "client",
                "token": token,
                "account": account,
                "direct": direct,
            }))
            .map_err(|error| error.to_string())
        }
        DirectPairKind::Computer => {
            let credential = request
                .credential
                .as_deref()
                .ok_or_else(|| "the pairing request has no machine credential".to_owned())?;
            let _ = request.request_id.as_deref();
            let computer = space
                .direct_pair_computer(
                    label,
                    credential.to_owned(),
                    request.name.clone(),
                    request.workspace.clone(),
                    request.device_name.clone(),
                )
                .await
                .map_err(|error| error.message().to_owned())?;
            if let Ok(mut access) = shared.access.write() {
                access.insert(*peer.as_bytes(), P2pPeerKind::Computer);
            }
            serde_json::to_vec(&json!({
                "version": 1,
                "ok": true,
                "kind": "computer",
                "computer": computer,
                "direct": direct,
            }))
            .map_err(|error| error.to_string())
        }
    }
}

fn direct_json(
    identity: &P2pIdentity,
    info: &DirectInfo,
    now: u64,
    cookie_name: Option<&str>,
) -> serde_json::Value {
    let relay_token = if info.relay_url.is_some() {
        if info.signed_ticket_relay {
            Some(PeerGrant::issue(&identity.secret_key(), now).encode_token())
        } else {
            info.relay_static_token.clone()
        }
    } else {
        None
    };
    json!({
        "endpoint_id": info.endpoint_id,
        "hints": info.hints.iter().map(ToString::to_string).collect::<Vec<_>>(),
        "relay_url": info.relay_url,
        "ca_sha256": info.ca_sha256.map(|pin| hex(&pin)),
        "qad_port": info.qad_port,
        "relay_token": relay_token,
        "cookie_name": cookie_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderValue, Method, Request};
    use neha::time::Timestamp;
    use neha_p2p::P2pClient;
    use neha_space::config::Storage;
    use std::time::Instant;
    use tower::ServiceExt as _;

    /// Polls a cheap in-memory predicate until it holds, for setup only.
    async fn wait_until(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !what() {
            assert!(Instant::now() < deadline, "the condition never held");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn test_config(root: &std::path::Path) -> neha_host::Config {
        neha_host::Config {
            root: root.to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: "http://localhost".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        }
    }

    /// A Local single-Space deployment whose default Space is open with its
    /// Owner provisioned, exactly as a finished setup leaves it.
    async fn local_hosting_with_space(
        root: &std::path::Path,
    ) -> (Arc<DeploymentRuntime>, HostAccount) {
        let store = neha_host::store::HostStore::open_fast_for_test(root)
            .await
            .expect("the Host store");
        let hosting = super::super::Hosting::for_test(test_config(root), store);
        let owner = hosting
            .cp
            .store()
            .create_account("owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        hosting
            .ensure_default_space(&owner)
            .await
            .expect("the default Space opens");
        (hosting, owner)
    }

    fn signed_ticket_relay() -> DirectOptions {
        DirectOptions {
            relay_url: Some("https://relay.invalid".to_owned()),
            relay_token: None,
            ca_sha256: None,
            qad_port: None,
        }
    }

    /// A waiter the test gates: it records every deadline the task asks to
    /// wait for and then parks until the test releases that one wait.
    fn gated_wait() -> (
        WaitUntil,
        Arc<std::sync::Mutex<Vec<u64>>>,
        Arc<tokio::sync::Notify>,
    ) {
        let deadlines = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&deadlines);
        let release = Arc::new(tokio::sync::Notify::new());
        let released = Arc::clone(&release);
        let wait: WaitUntil = Arc::new(move |deadline| {
            recorded.lock().unwrap().push(deadline);
            let released = Arc::clone(&released);
            async move { released.notified().await }.boxed()
        });
        (wait, deadlines, release)
    }

    /// Waits until the task has asked to wait for `count` deadlines.
    async fn wait_for_deadlines(deadlines: &Arc<std::sync::Mutex<Vec<u64>>>, count: usize) {
        wait_until(|| deadlines.lock().unwrap().len() >= count).await;
        let recorded = deadlines.lock().unwrap().clone();
        assert_eq!(
            recorded.len(),
            count,
            "no extra waits were scheduled: {recorded:?}"
        );
    }

    /// Reads back the auth token the endpoint currently holds for `relay`,
    /// by swapping in a probe entry.
    async fn installed_relay_token(server: &P2pServer, relay: &RelayUrl) -> Option<String> {
        server
            .endpoint()
            .insert_relay(
                relay.clone(),
                Arc::new(relay_entry(relay.clone(), None, Some("probe".to_owned()))),
            )
            .await
            .and_then(|previous| previous.auth_token.as_deref().map(str::to_owned))
    }

    /// Sends one raw HTTP/1.1 request over one ALPN of a real peer connection
    /// and returns the status with the body.
    async fn peer_http(
        client: &P2pClient,
        server: &P2pServer,
        alpn: &[u8],
        method: &str,
        path: &str,
        host: &str,
    ) -> (u16, String) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let (send, recv) = client
            .open_bi(server.addr(), alpn)
            .await
            .expect("the peer stream opens");
        let mut stream = neha_p2p::bridge::BiStream::new(send, recv);
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let text = String::from_utf8_lossy(&response).into_owned();
        let status = text
            .strip_prefix("HTTP/1.1 ")
            .and_then(|rest| rest.split(' ').next())
            .and_then(|status| status.parse::<u16>().ok())
            .unwrap_or_else(|| panic!("not an HTTP/1.1 response: {text}"));
        let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_owned();
        (status, body)
    }

    fn peer_request(
        method: Method,
        uri: &str,
        peer: Option<EndpointId>,
        bearer: Option<&str>,
    ) -> Request<axum::body::Body> {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(axum::http::header::HOST, "localhost")
            .body(axum::body::Body::empty())
            .expect("the request");
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(SocketAddr::from((
                [127, 0, 0, 1],
                40_000,
            ))));
        if let Some(peer) = peer {
            request
                .extensions_mut()
                .insert(PeerTransport::new(*peer.as_bytes()));
        }
        if let Some(bearer) = bearer {
            request.headers_mut().insert(
                axum::http::header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {bearer}")).expect("the bearer header"),
            );
        }
        request
    }

    async fn send(
        hosting: &Arc<DeploymentRuntime>,
        request: Request<axum::body::Body>,
    ) -> (axum::http::StatusCode, String) {
        let response = hosting
            .router()
            .oneshot(request)
            .await
            .expect("the router answers");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("the body");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    fn peer(seed: u8) -> EndpointId {
        P2pIdentity::from_bytes([seed; 32]).endpoint_id()
    }

    fn shared_with_window(
        kind: DirectPairKind,
        expires_at: u64,
        owner_account: Id,
    ) -> (Shared, [u8; 32]) {
        let token = [7_u8; 32];
        let shared = Shared {
            windows: Mutex::new(HashMap::from([(
                token,
                Window {
                    kind,
                    owner_account,
                    expires_at,
                    pair_id: "pair-id".to_owned(),
                    used_by: None,
                    frame_hash: None,
                    response: None,
                },
            )])),
            access: RwLock::new(HashMap::new()),
            info: RwLock::new(None),
            relay_grant: watch::channel(None).0,
        };
        (shared, token)
    }

    #[test]
    fn a_client_and_a_computer_cannot_use_each_others_alpn() {
        assert!(admits_alpn(ALPN_HTTP, P2pPeerKind::Client));
        assert!(!admits_alpn(ALPN_HTTP, P2pPeerKind::Computer));
        assert!(admits_alpn(ALPN_COMPUTER, P2pPeerKind::Computer));
        assert!(!admits_alpn(ALPN_COMPUTER, P2pPeerKind::Client));
        assert!(!admits_alpn(ALPN_PAIR, P2pPeerKind::Client));
        assert!(!admits_alpn(b"other", P2pPeerKind::Computer));
    }

    #[test]
    fn a_window_binds_the_first_endpoint_and_replays_only_the_same_frame() {
        let owner = Id::new();
        let (shared, token) = shared_with_window(DirectPairKind::Client, 1_000, owner);
        let first = peer(1);
        let second = peer(2);
        let hash = [3_u8; 32];
        let other_hash = [4_u8; 32];

        assert!(matches!(
            reserve_window(&shared, &token, first, hash, DirectPairKind::Client, 900),
            WindowReservation::Proceed { owner_account } if owner_account == owner
        ));
        // The same endpoint and frame wait for the first completion instead of
        // starting a second pair; once cached, the same retry gets the answer.
        assert!(matches!(
            reserve_window(&shared, &token, first, hash, DirectPairKind::Client, 900),
            WindowReservation::Cached(None)
        ));
        if let Ok(mut windows) = shared.windows.lock()
            && let Some(window) = windows.get_mut(&token)
        {
            window.response = Some(b"paired".to_vec());
        }
        assert!(matches!(
            reserve_window(&shared, &token, first, hash, DirectPairKind::Client, 900),
            WindowReservation::Cached(Some(response)) if response == b"paired"
        ));
        // A different endpoint, or the same endpoint with a different frame,
        // can never redeem the code.
        assert!(matches!(
            reserve_window(&shared, &token, second, hash, DirectPairKind::Client, 900),
            WindowReservation::Refuse(_)
        ));
        assert!(matches!(
            reserve_window(
                &shared,
                &token,
                first,
                other_hash,
                DirectPairKind::Client,
                900
            ),
            WindowReservation::Refuse(_)
        ));
    }

    #[test]
    fn a_window_refuses_wrong_kind_missing_and_expired_codes() {
        let owner = Id::new();
        let (shared, token) = shared_with_window(DirectPairKind::Computer, 1_000, owner);
        let first = peer(1);
        let hash = [3_u8; 32];
        // A Client request cannot consume a Computer window and leaves it
        // unused for the Computer it names.
        assert!(matches!(
            reserve_window(&shared, &token, first, hash, DirectPairKind::Client, 900),
            WindowReservation::Refuse(message) if message.contains("different device kind")
        ));
        assert!(matches!(
            reserve_window(&shared, &token, first, hash, DirectPairKind::Computer, 900),
            WindowReservation::Proceed { .. }
        ));
        // Expired and missing codes never reserve.
        let (expired, token) = shared_with_window(DirectPairKind::Client, 900, owner);
        assert!(matches!(
            reserve_window(&expired, &token, first, hash, DirectPairKind::Client, 900),
            WindowReservation::Refuse(message) if message.contains("expired")
        ));
        assert!(matches!(
            reserve_window(&shared, &[9_u8; 32], first, hash, DirectPairKind::Client, 900),
            WindowReservation::Refuse(message) if message.contains("expired")
        ));
    }

    #[test]
    fn an_expired_window_stays_readable_as_expired_until_it_is_pruned() {
        let owner = Id::new();
        let (shared, token) = shared_with_window(DirectPairKind::Client, 1_000, owner);
        let mut windows = shared.windows.lock().unwrap();
        let window = windows.get(&token).unwrap();
        assert_eq!(
            window_state(window, 400),
            DirectPairStatus {
                state: DirectPairPhase::Waiting,
                expires_in: 600
            }
        );
        // The code lapsed unused: its issuer reads `expired`, and the window
        // is kept for the retention period so a poll never skips to `404`.
        assert_eq!(
            window_state(window, 1_000),
            DirectPairStatus {
                state: DirectPairPhase::Expired,
                expires_in: 0
            }
        );
        prune_windows(&mut windows, 1_000 + EXPIRED_WINDOW_RETENTION_SECS - 1);
        assert!(windows.contains_key(&token));
        prune_windows(&mut windows, 1_000 + EXPIRED_WINDOW_RETENTION_SECS);
        assert!(!windows.contains_key(&token));
    }

    #[test]
    fn a_paired_window_stays_paired_after_it_expires() {
        let owner = Id::new();
        let (shared, token) = shared_with_window(DirectPairKind::Client, 1_000, owner);
        shared
            .windows
            .lock()
            .unwrap()
            .get_mut(&token)
            .unwrap()
            .response = Some(b"ok".to_vec());
        let windows = shared.windows.lock().unwrap();
        let window = windows.get(&token).unwrap();
        assert_eq!(window_state(window, 500).state, DirectPairPhase::Paired);
        assert_eq!(window_state(window, 2_000).state, DirectPairPhase::Paired);
        assert!(live_windows(&windows, 2_000).next().is_none());
    }

    #[test]
    fn a_pair_id_is_opaque_and_bound_to_one_window() {
        let identity = P2pIdentity::from_bytes([5_u8; 32]);
        let other = P2pIdentity::from_bytes([6_u8; 32]);
        let token = [9_u8; 32];
        let pair_id = pair_id_for(&identity, &token);
        assert_eq!(
            URL_SAFE_NO_PAD
                .decode(&pair_id)
                .expect("the pair id is base64url")
                .len(),
            16
        );
        assert_eq!(pair_id, pair_id_for(&identity, &token), "stable per window");
        assert_ne!(pair_id, pair_id_for(&identity, &[8_u8; 32]));
        assert_ne!(pair_id, pair_id_for(&other, &token));
    }

    #[test]
    fn the_relay_proxy_follows_https_proxy_and_no_proxy_like_the_clients() {
        let proxied = ProxyEnv::from_pairs([("HTTPS_PROXY", "http://proxy:3128")]);
        assert_eq!(
            relay_proxy_url("https://relay.example.com", &proxied)
                .expect("a public relay uses the proxy")
                .as_str(),
            "http://proxy:3128/"
        );
        assert_eq!(
            relay_proxy_url("https://relay.example.com:8443", &proxied)
                .expect("an explicit port keeps the proxy")
                .as_str(),
            "http://proxy:3128/"
        );
        let excluded = ProxyEnv::from_pairs([
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("NO_PROXY", "relay.example.com"),
        ]);
        assert!(
            relay_proxy_url("https://relay.example.com", &excluded).is_none(),
            "a NO_PROXY relay is reached directly"
        );
        let port_scoped = ProxyEnv::from_pairs([
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("NO_PROXY", "relay.example.com:8443"),
        ]);
        assert!(relay_proxy_url("https://relay.example.com:8443", &port_scoped).is_none());
        assert!(
            relay_proxy_url("https://relay.example.com", &port_scoped).is_some(),
            "the default port is 443"
        );
        let local = ProxyEnv::from_pairs([("HTTPS_PROXY", "http://proxy:3128")]);
        assert!(
            relay_proxy_url("https://localhost", &local).is_none(),
            "a loopback relay is never proxied"
        );
        assert!(
            relay_proxy_url("not a url", &proxied).is_none(),
            "an unparseable relay has no proxy"
        );
    }

    #[test]
    fn the_renewal_deadline_is_the_lead_before_expiry() {
        let schedule = RenewSchedule::production();
        let day = 24 * 60 * 60;
        assert_eq!(schedule.ttl, Duration::from_secs(30 * day));
        assert_eq!(renewal_deadline(30 * day, schedule.lead), 20 * day);
        // A grant already inside the lead is renewed at the next wake rather
        // than in the past.
        assert_eq!(renewal_deadline(5 * day, schedule.lead), 0);
    }

    #[tokio::test]
    async fn production_direct_codes_are_minted_only_for_the_space_owner() {
        let directory = tempfile::tempdir().unwrap();
        let store = neha_host::store::HostStore::open_fast_for_test(directory.path())
            .await
            .unwrap();
        let hosting = super::super::Hosting::for_test(
            neha_host::Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("owner@example.com", "Owner", "unused", true, 1)
            .await
            .unwrap();
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "direct-owner-test", "Direct", owner.id)
            .await
            .unwrap();
        hosting.cp.spaces().activate_space(space.id).await.unwrap();
        let runtime = DirectRuntime::start(&hosting, DirectOptions::lan())
            .await
            .expect("the direct runtime starts in the Local test deployment");
        let minted = hosting
            .cp
            .direct_pair_code(owner.id, DirectPairKind::Client)
            .await
            .expect("the Space Owner may mint a direct code");
        assert!(minted.code.starts_with("neha-connect/1:"));
        assert_eq!(minted.expires_in, CODE_TTL_SECS);
        assert!(!minted.pair_id.is_empty());
        let stranger = hosting
            .cp
            .store()
            .create_account("other@example.com", "Other", "unused", true, 1)
            .await
            .unwrap();
        assert!(
            hosting
                .cp
                .direct_pair_code(stranger.id, DirectPairKind::Client)
                .await
                .is_err(),
            "an account that owns no Space cannot mint a direct code"
        );
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn pair_state_is_readable_only_by_its_issuer_and_moves_forward() {
        let directory = tempfile::tempdir().unwrap();
        let (hosting, owner) = local_hosting_with_space(directory.path()).await;
        let runtime = DirectRuntime::start(&hosting, DirectOptions::lan())
            .await
            .expect("the direct runtime starts");
        let minted = hosting
            .cp
            .direct_pair_code(owner.id, DirectPairKind::Client)
            .await
            .expect("the Space Owner may mint a direct code");
        let waiting = hosting
            .cp
            .direct_pair_state(owner.id, &minted.pair_id)
            .await
            .expect("the issuer reads its own code");
        assert_eq!(waiting.state, DirectPairPhase::Waiting);
        assert!(
            (CODE_TTL_SECS.saturating_sub(5)..=CODE_TTL_SECS).contains(&waiting.expires_in),
            "expected waiting expires_in near {CODE_TTL_SECS}, got {}",
            waiting.expires_in
        );
        // Another Account's view, a made-up handle, and a window that lapsed
        // long ago are all the same `404`.
        let stranger = hosting
            .cp
            .store()
            .create_account("other@example.com", "Other", "unused", true, 1)
            .await
            .unwrap();
        assert!(matches!(
            hosting
                .cp
                .direct_pair_state(stranger.id, &minted.pair_id)
                .await,
            Err(HostingError::NotFound(_))
        ));
        assert!(matches!(
            hosting
                .cp
                .direct_pair_state(owner.id, "not-a-pair-id")
                .await,
            Err(HostingError::NotFound(_))
        ));
        // A device completed the pairing: `paired` stays even past the expiry.
        let token = ConnectCodeV1::decode(&minted.code)
            .expect("the minted code decodes")
            .token;
        runtime
            .shared
            .windows
            .lock()
            .unwrap()
            .get_mut(&token)
            .unwrap()
            .response = Some(b"paired".to_vec());
        let paired = hosting
            .cp
            .direct_pair_state(owner.id, &minted.pair_id)
            .await
            .unwrap();
        assert_eq!(paired.state, DirectPairPhase::Paired);
        runtime
            .shared
            .windows
            .lock()
            .unwrap()
            .get_mut(&token)
            .unwrap()
            .response = None;
        runtime
            .shared
            .windows
            .lock()
            .unwrap()
            .get_mut(&token)
            .unwrap()
            .expires_at = unix_now() - 1;
        let expired = hosting
            .cp
            .direct_pair_state(owner.id, &minted.pair_id)
            .await
            .unwrap();
        assert_eq!(
            expired,
            DirectPairStatus {
                state: DirectPairPhase::Expired,
                expires_in: 0
            }
        );
        // The expired window no longer counts against the owner's live codes.
        let second = hosting
            .cp
            .direct_pair_code(owner.id, DirectPairKind::Client)
            .await
            .expect("an expired code frees its slot");
        assert_ne!(second.pair_id, minted.pair_id);
        runtime.shutdown().await;
    }

    /// A Space that predates the pairing handle sends no `pair_id`; a client
    /// then reads an empty handle instead of failing to decode its code.
    #[test]
    fn a_direct_pair_response_without_a_pair_id_still_decodes() {
        let response: neha_host_api::routes::DirectPairResponse =
            serde_json::from_str(r#"{"code":"neha-connect/1:abc","expires_in":600}"#).unwrap();
        assert_eq!(response.pair_id, "");
        assert_eq!(response.expires_in, 600);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_renewal_task_installs_each_grant_at_its_renewal_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let (hosting, _owner) = local_hosting_with_space(directory.path()).await;
        let schedule = RenewSchedule {
            ttl: Duration::from_secs(120),
            lead: Duration::from_secs(60),
            retry: Duration::from_secs(30),
        };
        let (wait, deadlines, release) = gated_wait();
        let before = unix_now();
        let runtime = DirectRuntime::start_inner(&hosting, signed_ticket_relay(), schedule, wait)
            .await
            .expect("the direct runtime starts");
        let after = unix_now();
        let relay: RelayUrl = "https://relay.invalid".parse().unwrap();
        let mut grants = runtime.shared.relay_grant.subscribe();
        // The startup grant is the standard thirty-day one, and the first
        // wake is `lead` before it stops being accepted.
        let first = grants.borrow().clone().expect("the startup grant");
        assert!(
            (before + PEER_GRANT_TTL_SECS..=after + PEER_GRANT_TTL_SECS).contains(&first.exp),
            "startup grant exp {} outside [{}, {}]",
            first.exp,
            before + PEER_GRANT_TTL_SECS,
            after + PEER_GRANT_TTL_SECS
        );
        assert_eq!(
            installed_relay_token(&server_of(&runtime), &relay).await,
            Some(first.encode_token())
        );
        wait_for_deadlines(&deadlines, 1).await;
        assert_eq!(deadlines.lock().unwrap().as_slice(), [first.exp - 60]);
        // After the wake a fresh grant is installed in place and the next
        // wake follows from the new expiry.
        release.notify_one();
        let renewed = grants
            .wait_for(|grant| grant.as_ref().is_some_and(|grant| grant.exp != first.exp))
            .await
            .expect("the renewed grant")
            .clone()
            .expect("a grant");
        assert!(renewed.exp > unix_now() && renewed.exp <= unix_now() + 120);
        assert_ne!(renewed.nonce, first.nonce, "a renewal never reuses a nonce");
        renewed
            .verify(unix_now(), &runtime.identity.endpoint_id())
            .expect("the renewal is signed by this Space");
        assert_eq!(
            installed_relay_token(&server_of(&runtime), &relay).await,
            Some(renewed.encode_token()),
            "the endpoint's relay entry now carries the renewed token"
        );
        wait_for_deadlines(&deadlines, 2).await;
        assert_eq!(
            deadlines.lock().unwrap().as_slice(),
            [first.exp - 60, renewed.exp - 60]
        );
        runtime.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_grant_install_is_retried_after_the_retry_delay() {
        let directory = tempfile::tempdir().unwrap();
        let (hosting, _owner) = local_hosting_with_space(directory.path()).await;
        let schedule = RenewSchedule {
            ttl: Duration::from_secs(120),
            lead: Duration::from_secs(60),
            retry: Duration::from_secs(30),
        };
        let (wait, deadlines, release) = gated_wait();
        let runtime = DirectRuntime::start_inner(&hosting, signed_ticket_relay(), schedule, wait)
            .await
            .expect("the direct runtime starts");
        let grants = runtime.shared.relay_grant.subscribe();
        let first = grants.borrow().clone().expect("the startup grant");
        wait_for_deadlines(&deadlines, 1).await;
        // A closed endpoint cannot take the replacement: the task keeps the
        // old grant, waits out the retry delay, and tries again.
        server_of(&runtime).endpoint().close().await;
        let failed_at = unix_now();
        release.notify_one();
        wait_for_deadlines(&deadlines, 2).await;
        let retry_at = deadlines.lock().unwrap()[1];
        assert!(
            retry_at > failed_at && retry_at <= unix_now() + 30,
            "the retry is scheduled one retry delay ahead: {retry_at}"
        );
        assert_eq!(
            grants.borrow().as_ref().map(|grant| grant.exp),
            Some(first.exp),
            "the old grant stays installed"
        );
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn a_static_relay_token_is_never_renewed() {
        let directory = tempfile::tempdir().unwrap();
        let (hosting, _owner) = local_hosting_with_space(directory.path()).await;
        let (wait, deadlines, _release) = gated_wait();
        let options = DirectOptions {
            relay_token: Some("static-token".to_owned()),
            ..signed_ticket_relay()
        };
        let runtime = DirectRuntime::start_inner(
            &hosting,
            options,
            RenewSchedule {
                ttl: Duration::from_secs(120),
                lead: Duration::from_secs(1),
                retry: Duration::from_secs(1),
            },
            wait,
        )
        .await
        .expect("the direct runtime starts");
        assert!(
            runtime.shared.relay_grant.borrow().is_none(),
            "a static token is not a grant"
        );
        assert!(
            deadlines.lock().unwrap().is_empty(),
            "no renewal task waits"
        );
        assert!(
            hosting
                .cp
                .direct_renew_grant()
                .await
                .expect("the runtime answers")
                .is_none(),
            "a static-token relay answers 204"
        );
        runtime.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_revocation_notification_kicks_the_peer_without_waiting_for_the_fallback() {
        let server_identity = P2pIdentity::from_bytes([11; 32]);
        let server = Arc::new(
            P2pServer::start(
                &server_identity,
                EndpointOptions::loopback(),
                axum::Router::new(),
                AdmissionGate::allow_all(),
                None,
            )
            .await
            .unwrap(),
        );
        let client_identity = P2pIdentity::from_bytes([12; 32]);
        let client = P2pClient::start(&client_identity, EndpointOptions::loopback())
            .await
            .unwrap();
        let client_peer = client_identity.endpoint_id();
        let peers = Arc::new(std::sync::Mutex::new(vec![active_peer(
            client_peer,
            P2pPeerKind::Client,
        )]));
        let source_peers = Arc::clone(&peers);
        let source: ActivePeersSource = Arc::new(move || {
            let peers = Arc::clone(&source_peers);
            async move { Some(peers.lock().unwrap().clone()) }.boxed()
        });
        let shared = Arc::new(Shared {
            windows: Mutex::new(HashMap::new()),
            access: RwLock::new(HashMap::new()),
            info: RwLock::new(None),
            relay_grant: watch::channel(None).0,
        });
        let refresh = tokio::spawn(refresh_access(
            Arc::clone(&shared),
            Arc::downgrade(&server),
            source,
        ));
        wait_until(|| {
            shared
                .access
                .read()
                .unwrap()
                .contains_key(client_peer.as_bytes())
        })
        .await;
        let connection = client.dial(server.addr(), ALPN_HTTP).await.unwrap();
        wait_until(|| server.registry().active_for(client_peer) >= 1).await;

        // The Space stamps the row and notifies; the kick lands at once
        // instead of at the next fallback refresh. Wake all waiters as well as
        // storing one permit so sibling tests sharing the process-wide Notify
        // under `cargo test` cannot steal this test's wakeup.
        peers.lock().unwrap().clear();
        direct_peers_notify().notify_waiters();
        direct_peers_notify().notify_one();
        tokio::time::timeout(REFRESH_FALLBACK / 2, connection.closed())
            .await
            .expect("the connection closes before the fallback refresh");
        assert!(
            !shared
                .access
                .read()
                .unwrap()
                .contains_key(client_peer.as_bytes())
        );
        refresh.abort();
        client.close().await;
        server.endpoint().close().await;
    }

    fn active_peer(endpoint: EndpointId, kind: P2pPeerKind) -> P2pPeer {
        P2pPeer {
            peer_endpoint_id: endpoint_label(endpoint),
            kind,
            owner_user_id: Id::new(),
            session_id: None,
            computer_id: None,
            device_name: "device".to_owned(),
            created_at: Timestamp::now(),
            revoked_at: None,
        }
    }

    fn server_of(runtime: &DirectRuntime) -> Arc<P2pServer> {
        runtime.server.lock().unwrap().clone().expect("the server")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_computer_alpn_reaches_only_the_whitelisted_paths() {
        let directory = tempfile::tempdir().unwrap();
        let (hosting, _owner) = local_hosting_with_space(directory.path()).await;
        // A standalone routed endpoint, without the runtime's admissions
        // refresh: this test pins the router whitelist itself.
        let server_identity = P2pIdentity::from_bytes([23; 32]);
        let internal_origin = hosting.cp.public_origin();
        let peer_origin = format!("https://{}.p2p.neha.invalid", server_identity.slug16());
        let host = peer_origin.strip_prefix("https://").unwrap().to_owned();
        let http_app = hosting.peer_router(&internal_origin, &peer_origin);
        let computer_app = hosting.computer_peer_router(&internal_origin, &peer_origin);
        let server = P2pServer::start_routed(
            &server_identity,
            EndpointOptions::loopback(),
            http_app,
            computer_app,
            AdmissionGate::new(|_, _| true),
            None,
        )
        .await
        .expect("the routed test server starts");
        let computer_identity = P2pIdentity::from_bytes([21; 32]);
        let computer = P2pClient::start(&computer_identity, EndpointOptions::loopback())
            .await
            .unwrap();
        // The Computer channel itself passes the whitelist; the Space, not
        // the whitelist, answers it (here `401`, since no token is sent).
        let (status, _) = peer_http(
            &computer,
            &server,
            ALPN_COMPUTER,
            "GET",
            "/api/computer/socket",
            &host,
        )
        .await;
        assert_ne!(status, 403, "the Computer channel socket is allowed");
        // Everything else on the Host API, the sign-in surface, the Space
        // API, and the Computer ticket route is refused before any route runs,
        // with an empty body rather than a route's own refusal.
        for (method, path) in [
            ("GET", "/api/host/config"),
            ("POST", "/api/host/config"),
            ("POST", "/api/host/direct/pair"),
            ("POST", "/api/host/login"),
            ("POST", "/api/login"),
            ("GET", "/api/space/bootstrap"),
            ("POST", "/api/computer/ticket"),
            ("GET", "/api/socket/"),
        ] {
            let (status, body) =
                peer_http(&computer, &server, ALPN_COMPUTER, method, path, &host).await;
            assert_eq!(status, 403, "{method} {path} is refused");
            assert!(
                body.is_empty(),
                "{method} {path} carries no route answer: {body}"
            );
        }
        // The one exception: the renewal route passes the whitelist and is
        // refused by its own guard, because this peer is not paired.
        let (status, body) = peer_http(
            &computer,
            &server,
            ALPN_COMPUTER,
            "POST",
            "/api/host/direct/renew-grant",
            &host,
        )
        .await;
        assert_eq!(status, 403);
        assert!(
            body.contains("not paired"),
            "the route's own guard answered: {body}"
        );
        // Any other method on that path stays behind the whitelist.
        let (status, body) = peer_http(
            &computer,
            &server,
            ALPN_COMPUTER,
            "GET",
            "/api/host/direct/renew-grant",
            &host,
        )
        .await;
        assert_eq!(status, 403);
        assert!(
            body.is_empty(),
            "GET on the renewal path never reaches a route: {body}"
        );
        // A Client device's `neha-http/1` is not whitelisted: it reaches the
        // Host API as before.
        let client_identity = P2pIdentity::from_bytes([22; 32]);
        let client = P2pClient::start(&client_identity, EndpointOptions::loopback())
            .await
            .unwrap();
        let (status, _) = peer_http(
            &client,
            &server,
            ALPN_HTTP,
            "GET",
            "/api/host/config",
            &host,
        )
        .await;
        assert_eq!(status, 200, "a Client peer still reaches the Host API");
        client.close().await;
        computer.close().await;
        let _ = server.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn renew_grant_answers_only_a_paired_peer_authenticated_as_itself() {
        let directory = tempfile::tempdir().unwrap();
        let (hosting, owner) = local_hosting_with_space(directory.path()).await;
        let runtime = DirectRuntime::start(&hosting, signed_ticket_relay())
            .await
            .expect("the direct runtime starts");
        let space = hosting
            .local_space_server()
            .await
            .expect("the Local Space is serving");
        let renew = "/api/host/direct/renew-grant";
        // Not over the direct transport: refused before any identity is read.
        let (status, _) = send(
            &hosting,
            peer_request(Method::POST, renew, None, Some("anything")),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
        // Over the transport, but not a peer of this Space.
        let phone = peer(31);
        let (status, body) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(phone), None),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
        assert!(body.contains("not paired"), "{body}");
        // Paired as a Client: the pairing Session must be the one on the wire.
        let (token, session_id) = hosting
            .cp
            .issue_host_session_with_id(owner.id, "p2p", "phone")
            .await
            .unwrap();
        space
            .direct_pair_client(endpoint_label(phone), "phone".to_owned(), session_id)
            .await
            .unwrap();
        let (status, _) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(phone), None),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        let (other_token, _other_session) = hosting
            .cp
            .issue_host_session_with_id(owner.id, "browser", "other")
            .await
            .unwrap();
        let (status, _) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(phone), Some(&other_token)),
        )
        .await;
        assert_eq!(
            status,
            axum::http::StatusCode::FORBIDDEN,
            "another Host Session of the same Account did not pair this device"
        );
        let before = unix_now();
        let (status, body) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(phone), Some(&token)),
        )
        .await;
        let after = unix_now();
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        let renewed: neha_host_api::routes::DirectRenewGrantResponse =
            serde_json::from_str(&body).unwrap();
        let grant = PeerGrant::decode_token(&renewed.relay_token).expect("a grant token");
        grant
            .verify(after, &runtime.identity.endpoint_id())
            .expect("the grant is signed by this Space");
        assert_eq!(renewed.expires_at, grant.exp);
        assert!(
            (before + PEER_GRANT_TTL_SECS..=after + PEER_GRANT_TTL_SECS)
                .contains(&renewed.expires_at),
            "the grant lives thirty days from now: {} not in [{}, {}]",
            renewed.expires_at,
            before + PEER_GRANT_TTL_SECS,
            after + PEER_GRANT_TTL_SECS
        );
        let (status, body) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(phone), Some(&token)),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_ne!(
            serde_json::from_str::<neha_host_api::routes::DirectRenewGrantResponse>(&body)
                .unwrap()
                .relay_token,
            renewed.relay_token,
            "every renewal issues a fresh grant"
        );
        // Revoking the pairing Session ends the device's authority, even
        // while it still presents the old token.
        hosting
            .cp
            .revoke_session_for_account(owner.id, session_id)
            .await
            .unwrap();
        let (status, body) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(phone), Some(&token)),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN, "{body}");
        assert!(body.contains("not paired"), "{body}");
        // Paired as a Computer: its machine credential is the identity.
        let machine = peer(32);
        let credential = URL_SAFE_NO_PAD.encode([0xab_u8; 32]);
        let computer = space
            .direct_pair_computer(
                endpoint_label(machine),
                credential.clone(),
                None,
                None,
                "machine".to_owned(),
            )
            .await
            .unwrap();
        let row = space
            .direct_active_peers()
            .await
            .unwrap()
            .into_iter()
            .find(|peer| peer.peer_endpoint_id == endpoint_label(machine))
            .expect("the Computer peer row");
        assert_eq!(row.computer_id, Some(computer));
        let (status, _) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(machine), None),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        let (status, _) = send(
            &hosting,
            peer_request(
                Method::POST,
                renew,
                Some(machine),
                Some(&URL_SAFE_NO_PAD.encode([0xcd_u8; 32])),
            ),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        let (status, body) = send(
            &hosting,
            peer_request(Method::POST, renew, Some(machine), Some(&credential)),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        assert!(
            serde_json::from_str::<neha_host_api::routes::DirectRenewGrantResponse>(&body)
                .unwrap()
                .relay_token
                .starts_with("neha-grant/1:"),
            "{body}"
        );
        runtime.shutdown().await;
    }
}
