//! The deployment's self-hosted direct-access runtime.
//!
//! `neha serve --direct` starts one iroh endpoint for a Local single-Space
//! deployment, serves paired Client and Remote Local Computer traffic through
//! the same deployment router, and hands out one-time connect codes through the
//! Host API. Pairing codes are minted only for the Space Owner; a successful
//! pair records a `p2p_peers` row and, for a Client, issues its Host Session.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_host::control_plane::direct::{
    DirectAccess, DirectPairCode, DirectPairFuture, DirectPairKind,
};
use neha_host::store::HostAccount;
use neha_host::types::HostingError;
use neha_p2p::codec::{
    AdminBootstrapTicket, ConnectCodeOptions, ConnectCodeV1, PeerGrant, verify_pair_token,
};
use neha_p2p::hints::filter_hints_current;
use neha_p2p::{
    ALPN_COMPUTER, ALPN_HTTP, ALPN_PAIR, AdmissionGate, EndpointId, EndpointOptions, P2pIdentity,
    P2pServer, PairHandler, pair_handler, relay_entry,
};
use neha_record::store::P2pPeerKind;
use neha_space::config::DeploymentMode;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;

use super::DeploymentRuntime;

/// The longest one direct pairing code may live.
const CODE_TTL_SECS: u64 = 600;
/// The most live pairing codes one process keeps.
const MAX_WINDOWS: usize = 32;
/// The most live pairing codes one owner keeps.
const MAX_WINDOWS_PER_OWNER: usize = 8;
/// How often the runtime refreshes the active-peer admission set from the Space.
const REFRESH: Duration = Duration::from_millis(100);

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
    /// Set before the asynchronous side effects start, so two different
    /// endpoints cannot both redeem one code and one endpoint can retry.
    used_by: Option<EndpointId>,
    frame_hash: Option<[u8; 32]>,
    response: Option<Vec<u8>>,
}

struct Shared {
    windows: Mutex<HashMap<[u8; 32], Window>>,
    access: RwLock<HashMap<[u8; 32], P2pPeerKind>>,
    info: RwLock<Option<DirectInfo>>,
}

/// One running direct-access endpoint.
pub struct DirectRuntime {
    hosting: Weak<DeploymentRuntime>,
    identity: P2pIdentity,
    server: Mutex<Option<Arc<P2pServer>>>,
    shared: Arc<Shared>,
    task: Mutex<Option<JoinHandle<()>>>,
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
        if let Some(url) = &relay_url {
            let relay = url.parse::<neha_p2p::RelayUrl>().map_err(|_| {
                HostingError::Unavailable(
                    "the direct relay URL is not a valid relay origin".to_owned(),
                )
            })?;
            let auth_token = if let Some(token) = &options.relay_token {
                Some(token.clone())
            } else {
                Some(PeerGrant::issue(&identity.secret_key(), now).encode_token())
            };
            relays.push(relay_entry(relay, options.qad_port, auth_token));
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
        }
        let endpoint_options = EndpointOptions {
            relays,
            loopback_only: false,
            bind_port: saved_port,
            strict_pq: true,
            ca_tls_config,
            proxy_url: None,
        };

        let shared = Arc::new(Shared {
            windows: Mutex::new(HashMap::new()),
            access: RwLock::new(HashMap::new()),
            info: RwLock::new(None),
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
                    windows.retain(|_, window| window.expires_at > now);
                    !windows.is_empty()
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
        let app = hosting.peer_router(&internal_origin, &peer_origin);
        let server = P2pServer::start(&identity, endpoint_options, app, admission, Some(handler))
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
            task: Mutex::new(None),
            profile_path,
            peer_origin: peer_origin.clone(),
            internal_origin: internal_origin.clone(),
        });
        runtime.write_profile();
        hosting
            .cp
            .set_direct_access(Arc::clone(&runtime) as Arc<dyn DirectAccess>);
        let refresh = tokio::spawn(refresh_access(
            Arc::downgrade(hosting),
            Arc::clone(&runtime.shared),
            Arc::downgrade(&server),
        ));
        if let Ok(mut slot) = runtime.task.lock() {
            *slot = Some(refresh);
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
        let task = self.task.lock().ok().and_then(|mut slot| slot.take());
        if let Some(task) = task {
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
            .store()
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
        windows.retain(|_, window| window.expires_at > now);
        if windows.len() >= MAX_WINDOWS {
            return Err("too many active direct pairing codes; wait for one to expire".to_owned());
        }
        if windows
            .values()
            .filter(|window| window.owner_account == account)
            .count()
            >= MAX_WINDOWS_PER_OWNER
        {
            return Err("too many active direct pairing codes; wait for one to expire".to_owned());
        }
        windows.insert(
            code.token,
            Window {
                kind,
                owner_account: account,
                expires_at: code.expires_at,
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
        })
    }
}

impl DirectAccess for DirectRuntime {
    fn issue_code<'a>(&'a self, account: Id, kind: DirectPairKind) -> DirectPairFuture<'a> {
        Box::pin(async move { self.issue_code_inner(account, kind).await })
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
    windows.retain(|_, window| window.expires_at > now);
    let Some(window) = windows.get_mut(token) else {
        return WindowReservation::Refuse("the pairing code is not valid or has expired");
    };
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
                .store()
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
            if let Ok(spaces) = hosting.cp.store().spaces_for_owner(owner_account).await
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

async fn refresh_access(
    hosting: Weak<DeploymentRuntime>,
    shared: Arc<Shared>,
    server: Weak<P2pServer>,
) {
    loop {
        if let Some(hosting) = hosting.upgrade()
            && let Some(space) = hosting.local_space_server().await
            && let Ok(peers) = space.direct_active_peers().await
        {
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
                    tokio::time::sleep(REFRESH).await;
                    continue;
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
            if let Some(server) = server.upgrade() {
                for key in removed {
                    if let Ok(id) = EndpointId::from_bytes(&key) {
                        server.kick(id);
                    }
                }
            }
        }
        tokio::time::sleep(REFRESH).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha_space::config::Storage;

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
                    used_by: None,
                    frame_hash: None,
                    response: None,
                },
            )])),
            access: RwLock::new(HashMap::new()),
            info: RwLock::new(None),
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

    #[tokio::test]
    async fn production_direct_codes_are_minted_only_for_the_space_owner() {
        let directory = tempfile::tempdir().unwrap();
        let store = neha_host::store::HostStore::open(directory.path())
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
            .store
            .create_account("owner@example.com", "Owner", "unused", true, 1)
            .await
            .unwrap();
        let space = hosting
            .cp
            .store
            .insert_space(Id::new(), "direct-owner-test", "Direct", owner.id)
            .await
            .unwrap();
        hosting.cp.store.activate_space(space.id).await.unwrap();
        let runtime = DirectRuntime::start(&hosting, DirectOptions::lan())
            .await
            .expect("direct runtime starts in the Local test deployment");
        let minted = hosting
            .cp
            .direct_pair_code(owner.id, DirectPairKind::Client)
            .await
            .expect("the Space Owner may mint a direct code");
        assert!(minted.code.starts_with("neha-connect/1:"));
        assert_eq!(minted.expires_in, CODE_TTL_SECS);
        let stranger = hosting
            .cp
            .store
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
}
