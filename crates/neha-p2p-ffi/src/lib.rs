//! UniFFI bindings for the self-hosted P2P transport: the API the Android
//! shell (and later the iOS shell) calls to pair with a Space and to serve it
//! through a local loopback bridge.
//!
//! Every function takes and returns plain JSON text so the contract with the
//! shell is explicit and versioned by its field names:
//!
//! * [`pair_connect_code`] pairs this device and returns the session token,
//!   the Host account, and the direct target;
//! * [`start_bridge`] serves one saved direct target on
//!   `http://neha-peer-<slug16>.localhost:<port>` behind the
//!   `_neha_bridge_gate` cookie; [`bridge_status`] and [`stop_bridge`] observe
//!   and end it;
//! * [`forget_peer`] stops a bridge that uses the given identity and deletes
//!   that identity file;
//! * [`apply_relay_grant`] hands a renewed relay grant to the running bridge
//!   without restarting it.
//!
//! All functions block while they work (pairing for up to 30 seconds) and
//! must be called off the Android main thread. The shell owns the identity
//! path, the saved direct target, and the gate cookie; this library never
//! writes the session token, the relay token, or the gate cookie to disk.
//!
//! The iroh endpoint always requires relay protocol v3 and the
//! X25519MLKEM768 key exchange, never contacts the public n0 relay or DNS,
//! and admits only the `neha-pair/1` and `neha-http/1` client protocols.

uniffi::setup_scaffolding!();

mod code;
mod error;
mod identity;
mod pair;
mod runtime;
mod target;

#[cfg(target_os = "android")]
mod android;

pub use error::FfiError;

/// Pairs this device with the Space named in a `neha-connect/1:` code.
///
/// `code` is the scanned or pasted text: either the bare code or the whole
/// mixed QR URL whose `#p2p=` fragment carries it. `device_name` is the name
/// the Space shows for this device (1 to 256 characters). `identity_path` is
/// a file path in the app's private directory; the device's P2P key is created
/// there with mode 0600 on first use. `relay_token` is needed only when the
/// Space's relay uses a static token, which a connect code cannot carry.
///
/// On success returns `{"token":...,"account":...,"direct":{...},"computer":null}`.
/// `direct` is the direct target to save and later pass to [`start_bridge`];
/// the token is the Host session cookie value for the `direct.cookie_name`
/// cookie. Nothing but the identity file is written to disk.
#[uniffi::export]
pub fn pair_connect_code(
    code: String,
    device_name: String,
    identity_path: String,
    relay_token: Option<String>,
) -> Result<String, FfiError> {
    runtime::block_on(pair::pair_connect_code(
        &code,
        &device_name,
        &identity_path,
        relay_token.as_deref(),
    ))
}

/// Starts the local bridge for one saved direct target, replacing any bridge
/// that already runs, and keeps it alive until [`stop_bridge`] or
/// [`forget_peer`].
///
/// `target_json` is the `direct` object of a pairing answer. Returns
/// `{"url":"http://neha-peer-<slug16>.localhost:<port>","gate_cookie":
/// "_neha_bridge_gate=...; Path=/; HttpOnly; SameSite=Strict","peer_origin":
/// "https://<slug16>.p2p.neha.invalid"}`. The WebView loads `url` after the
/// shell sets `gate_cookie` on that exact origin with `CookieManager`; the
/// bridge answers 403 to any request without it. The cookie value is fresh on
/// every start and is never stored by this library.
#[uniffi::export]
pub fn start_bridge(target_json: String, identity_path: String) -> Result<String, FfiError> {
    runtime::block_on(runtime::start_bridge(&target_json, &identity_path))
}

/// Stops the running bridge and releases its sockets; a no-op when none runs.
#[uniffi::export]
pub fn stop_bridge() {
    runtime::block_on(runtime::stop_bridge())
}

/// Returns the bridge status: `{"running":false}` or `{"running":true,"url":
/// ...,"peer_origin":...}`.
#[uniffi::export]
pub fn bridge_status() -> String {
    runtime::bridge_status()
}

/// Forgets the device identity at `identity_path`: stops the bridge when it
/// uses that identity, deletes the identity file when it exists, and returns
/// `{"running":...,"identity_path":...,"identity_deleted":...}` plus `url` and
/// `peer_origin` while a bridge still runs. The saved direct target and the
/// session cookie stay under the shell's control.
#[uniffi::export]
pub fn forget_peer(identity_path: String) -> Result<String, FfiError> {
    runtime::block_on(runtime::forget_peer(&identity_path))
}

/// Replaces the relay grant the running bridge for `target_json` dials its
/// relay with.
///
/// A Space behind a signed-ticket relay hands a paired device a grant that
/// lasts a month. When it is close to expiry the shell asks the Space for a
/// new one through the running bridge (`POST /api/host/direct/renew-grant`
/// with the bridge gate cookie and the paired session), saves it, and hands
/// it here. The endpoint keeps its connections; its next relay (re)connection
/// presents the new token.
///
/// `target_json` is the saved `direct` object and `relay_token` the renewed
/// `neha-grant/1:` token it carries; the two must agree, so the record the
/// shell saved and the grant the bridge dials with are one fact. Returns
/// `{"updated":true}`, or `{"updated":false,"reason":"no_bridge"}` when no
/// bridge runs and `"another_space"` when it runs for another Space. Nothing
/// is written to disk, and the token never reaches an error or a log.
#[uniffi::export]
pub fn apply_relay_grant(target_json: String, relay_token: String) -> Result<String, FfiError> {
    runtime::block_on(runtime::apply_relay_grant(&target_json, &relay_token))
}
