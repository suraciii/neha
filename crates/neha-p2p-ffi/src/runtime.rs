//! The process-wide tokio runtime, the one live local bridge, and its status.
//!
//! Every exported function is synchronous on the Kotlin side and runs its
//! async work on a small runtime owned by this module, so the shell calls it
//! from a background thread exactly like its other blocking work. At most one
//! bridge runs at a time; starting another replaces it, and `forget_peer`
//! stops it only when it is the one using the forgotten identity.

use std::{
    future::Future,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
};

use neha_p2p::{
    EndpointId, P2pClient, RelayUrl,
    bridge::{BridgeError, LocalBridge},
    relay_entry,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::error::FfiError;
use crate::identity;
use crate::target::{DirectTarget, parse_grant_token};

/// Worker threads of the runtime: a client endpoint and one bridge never
/// need more, and idle threads cost battery.
const RUNTIME_WORKER_THREADS: usize = 2;

static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(RUNTIME_WORKER_THREADS)
        .thread_name("neha-p2p-ffi")
        .enable_all()
        .build()
        .expect("the tokio runtime could not start")
});
/// Serializes bridge start, stop, and forget transitions.
static TRANSITION: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));
static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

struct Running {
    bridge: LocalBridge,
    client: Arc<P2pClient>,
    identity_path: PathBuf,
    /// The Space the bridge serves, to match a renewed grant to its bridge.
    remote_id: EndpointId,
    url: String,
    peer_origin: String,
}

impl Running {
    /// The bridge's local URL and canonical peer origin.
    fn descriptor(&self) -> (&str, &str) {
        (&self.url, &self.peer_origin)
    }
}

/// Runs `future` to completion on the crate runtime, blocking the caller.
///
/// On Android the caller is a Java thread, so the runtime's `block_on` is
/// used directly. From inside a multi-threaded tokio runtime (tests) the
/// current worker steps aside with `block_in_place` first.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(future)),
        Err(_) => RUNTIME.block_on(future),
    }
}

fn lock_running() -> std::sync::MutexGuard<'static, Option<Running>> {
    RUNNING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Starts the local bridge for `target_json` using the identity at
/// `identity_path`, replacing any bridge that already runs.
///
/// Returns `{"url":"http://neha-peer-<slug16>.localhost:<port>","gate_cookie":
/// "_neha_bridge_gate=...; Path=/; HttpOnly; SameSite=Strict","peer_origin":
/// "https://<slug16>.p2p.neha.invalid"}`. The gate cookie is a fresh
/// 256-bit capability for every start and exists only in this answer.
pub(crate) async fn start_bridge(
    target_json: &str,
    identity_path: &str,
) -> Result<String, FfiError> {
    // Validate everything before touching the running bridge.
    let target = DirectTarget::from_json(target_json).map_err(FfiError::invalid_target)?;
    let options = target
        .endpoint_options()
        .map_err(FfiError::invalid_target)?;
    let remote = target.remote_addr().map_err(FfiError::invalid_target)?;
    let peer_origin = target.peer_origin().map_err(FfiError::invalid_target)?;
    let path = identity::identity_path(identity_path)?;
    let identity = identity::load_identity(&path)?;

    let _transition = TRANSITION.lock().await;
    stop_running().await;
    let client = match P2pClient::start(&identity, options).await {
        Ok(client) => Arc::new(client),
        Err(error) => {
            return Err(FfiError::bridge(format!(
                "cannot start the P2P client: {error}"
            )));
        }
    };
    let slug = neha_p2p::slug16_of(remote.id);
    let remote_id = remote.id;
    let bridge = match start_listener(Arc::clone(&client), remote, &slug).await {
        Ok(bridge) => bridge,
        Err(error) => {
            client.close().await;
            return Err(error);
        }
    };
    let output = json!({
        "url": bridge.url,
        "gate_cookie": bridge.cookie_header(),
        "peer_origin": peer_origin,
    });
    let url = bridge.url.clone();
    *lock_running() = Some(Running {
        bridge,
        client,
        identity_path: path,
        remote_id,
        url,
        peer_origin,
    });
    Ok(output.to_string())
}

/// Replaces the relay grant the running bridge for `target_json` dials its
/// relay with.
///
/// The shell calls this once it obtained a renewed `neha-grant/1:` grant for
/// this device from the Space, through the running bridge. The endpoint keeps
/// its connections and addresses; its next relay (re)connection presents the
/// new token. Returns `{"updated":true}`, or `{"updated":false,"reason":
/// "no_bridge"}` when no bridge runs for that Space. Nothing is written to
/// disk, and the token never reaches an error or a log.
pub(crate) async fn apply_relay_grant(
    target_json: &str,
    relay_token: &str,
) -> Result<String, FfiError> {
    let target = DirectTarget::from_json(target_json).map_err(FfiError::invalid_target)?;
    let token = parse_grant_token(relay_token).map_err(FfiError::invalid_argument)?;
    let remote_id = target.endpoint_id().map_err(FfiError::invalid_target)?;
    let Some(url) = target.relay_url.as_deref() else {
        return Err(FfiError::invalid_target(
            "the direct target has no relay to renew",
        ));
    };
    // The saved target and the applied token are one fact; a shell that
    // passes two different grants saved one thing and dials with another.
    if target.relay_token.as_deref().map(str::trim) != Some(token.as_str()) {
        return Err(FfiError::invalid_argument(
            "the relay token does not match the saved target",
        ));
    }
    let relay: RelayUrl = url.parse().map_err(|_| {
        FfiError::invalid_target("the direct relay URL is not a valid relay origin")
    })?;
    let client = {
        let running = lock_running();
        match running.as_ref() {
            Some(running) if running.remote_id == remote_id => Arc::clone(&running.client),
            Some(_) => {
                return Ok(json!({"updated": false, "reason": "another_space"}).to_string());
            }
            None => return Ok(json!({"updated": false, "reason": "no_bridge"}).to_string()),
        }
    };
    let entry = Arc::new(relay_entry(relay.clone(), target.qad_port, Some(token)));
    client
        .endpoint()
        .insert_relay(relay, entry)
        .await
        .ok_or_else(|| FfiError::bridge("the local bridge is no longer running"))?;
    Ok(json!({"updated": true}).to_string())
}

/// Binds the bridge on the port derived from the peer label, so the WebView
/// origin survives a stop/start cycle, and falls back to an OS-chosen port
/// when another process holds that one.
async fn start_listener(
    client: Arc<P2pClient>,
    remote: neha_p2p::EndpointAddr,
    slug: &str,
) -> Result<LocalBridge, FfiError> {
    let port = derived_bridge_port(slug);
    let client_for_fallback = Arc::clone(&client);
    match LocalBridge::start(client, remote.clone(), slug, None, Some(port)).await {
        Ok(bridge) => Ok(bridge),
        Err(BridgeError::Bind(_)) => {
            LocalBridge::start(client_for_fallback, remote, slug, None, None)
                .await
                .map_err(|error| {
                    FfiError::bridge(format!("cannot start the local bridge: {error}"))
                })
        }
        Err(error) => Err(FfiError::bridge(format!(
            "cannot start the local bridge: {error}"
        ))),
    }
}

/// Stops the running bridge, if any, and releases its client.
pub(crate) async fn stop_bridge() {
    let _transition = TRANSITION.lock().await;
    stop_running().await;
}

async fn stop_running() {
    let Some(running) = lock_running().take() else {
        return;
    };
    running.bridge.shutdown().await;
    running.client.close().await;
}

/// Returns the bridge status JSON.
pub(crate) fn bridge_status() -> String {
    let slot = lock_running();
    status_json(
        slot.as_ref().map(|running| running.descriptor()),
        None,
        None,
    )
}

/// Stops the bridge when it uses `identity_path`, deletes that identity file
/// when it exists, and returns the status JSON with `identity_path` and
/// `identity_deleted`. The shell keeps ownership of the saved direct target.
pub(crate) async fn forget_peer(identity_path: &str) -> Result<String, FfiError> {
    let path = identity::identity_path(identity_path)?;
    let _transition = TRANSITION.lock().await;
    let running = {
        let mut slot = lock_running();
        if slot
            .as_ref()
            .is_some_and(|running| running.identity_path == path)
        {
            slot.take()
        } else {
            None
        }
    };
    if let Some(running) = running {
        running.bridge.shutdown().await;
        running.client.close().await;
    }
    let identity_deleted = match std::fs::remove_file(&path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(FfiError::identity(format!(
                "the identity file cannot be removed: {error}"
            )));
        }
    };
    Ok(status_json(
        lock_running().as_ref().map(Running::descriptor),
        Some(identity_path),
        Some(identity_deleted),
    ))
}

/// The public part of a running bridge: its local URL and peer origin.
fn status_json(
    running: Option<(&str, &str)>,
    identity_path: Option<&str>,
    identity_deleted: Option<bool>,
) -> String {
    let mut status = json!({"running": running.is_some()});
    if let Some((url, peer_origin)) = running {
        status["url"] = json!(url);
        status["peer_origin"] = json!(peer_origin);
    }
    if let Some(path) = identity_path {
        status["identity_path"] = json!(path);
    }
    if let Some(deleted) = identity_deleted {
        status["identity_deleted"] = json!(deleted);
    }
    status.to_string()
}

/// Lowest port a derived bridge port can take.
const BRIDGE_PORT_BASE: u32 = 16_384;
/// Size of the derived port range, up to 65535.
const BRIDGE_PORT_SPAN: u32 = 65_536 - BRIDGE_PORT_BASE;
const BRIDGE_PORT_DOMAIN: &[u8] = b"neha-p2p-bridge-port-v1";

/// Derives the stable local port of one peer from its 16-character label.
pub(crate) fn derived_bridge_port(slug16: &str) -> u16 {
    let digest = Sha256::digest([BRIDGE_PORT_DOMAIN, slug16.as_bytes()].concat());
    let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % BRIDGE_PORT_SPAN;
    (BRIDGE_PORT_BASE + value) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_derived_port_is_stable_and_inside_the_range() {
        let port = derived_bridge_port("27loajpwfzhrnydt");
        assert_eq!(port, derived_bridge_port("27loajpwfzhrnydt"));
        assert!((BRIDGE_PORT_BASE as u16..=u16::MAX).contains(&port));
        assert_ne!(port, derived_bridge_port("0000000000000000"));
    }

    #[test]
    fn a_running_bridge_is_reported_with_its_url_and_origin() {
        let running = (
            "http://neha-peer-27loajpwfzhrnydt.localhost:40000",
            "https://27loajpwfzhrnydt.p2p.neha.invalid",
        );
        assert_eq!(
            status_json(Some(running), None, None),
            r#"{"peer_origin":"https://27loajpwfzhrnydt.p2p.neha.invalid","running":true,"url":"http://neha-peer-27loajpwfzhrnydt.localhost:40000"}"#
        );
        assert_eq!(status_json(None, None, None), r#"{"running":false}"#);
        assert_eq!(
            status_json(None, Some("/k"), Some(false)),
            r#"{"identity_deleted":false,"identity_path":"/k","running":false}"#
        );
        assert_eq!(
            status_json(Some(running), Some("/k"), Some(true)),
            r#"{"identity_deleted":true,"identity_path":"/k","peer_origin":"https://27loajpwfzhrnydt.p2p.neha.invalid","running":true,"url":"http://neha-peer-27loajpwfzhrnydt.localhost:40000"}"#
        );
    }
}
