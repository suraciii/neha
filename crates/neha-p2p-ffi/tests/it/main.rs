//! Integration tests: a real loopback `P2pServer` pairs the FFI client over
//! `neha-pair/1`, then serves the bridge the FFI starts for it.
//!
//! The tests call the exported functions exactly as the Android shell does:
//! synchronous calls from a thread that does not belong to the crate runtime.

use std::{
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{Router, extract::State, routing::get};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use neha_p2p::{
    AdmissionGate, ConnectCodeOptions, ConnectCodeV1, EndpointId, EndpointOptions, P2pIdentity,
    P2pServer, pair_handler,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpStream as TokioTcpStream,
};

/// Serializes the tests that touch the process-wide bridge.
static BRIDGE_LOCK: Mutex<()> = Mutex::new(());

fn bridge_lock() -> std::sync::MutexGuard<'static, ()> {
    // One test's failure must not poison the others.
    BRIDGE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A syntactically valid client code for a Space that is not running.
fn unreachable_code(seed: u8) -> String {
    ConnectCodeV1::issue(
        &P2pIdentity::from_bytes([seed; 32]),
        ConnectCodeOptions::default(),
        now_unix(),
    )
    .unwrap()
    .encode()
    .unwrap()
}

const TOKEN: &str = "test-session-token";

#[derive(Clone)]
enum PairMode {
    Accept,
    Refuse(&'static str),
    TokenWithoutDirect,
}

struct FixtureState {
    mode: PairMode,
    /// Filled once the server published its loopback hints.
    code: Mutex<String>,
    direct: Mutex<Value>,
    /// Peers that paired and may now use `neha-http/1`.
    admitted: Mutex<Vec<EndpointId>>,
    requests: Mutex<Vec<Value>>,
    hits: AtomicUsize,
}

async fn hello(State(state): State<Arc<FixtureState>>) -> String {
    state.hits.fetch_add(1, Ordering::Relaxed);
    "bridge-ok".to_owned()
}

fn label(identity: &P2pIdentity) -> String {
    URL_SAFE_NO_PAD.encode(identity.public_bytes())
}

async fn handle_pair(
    state: Arc<FixtureState>,
    peer: EndpointId,
    frame: Vec<u8>,
) -> Result<Vec<u8>, String> {
    let request: Value = serde_json::from_slice(&frame).map_err(|error| error.to_string())?;
    state.requests.lock().unwrap().push(request.clone());
    let response = match state.mode {
        PairMode::Accept => {
            state.admitted.lock().unwrap().push(peer);
            json!({
                "version": 1,
                "ok": true,
                "kind": "client",
                "token": TOKEN,
                "account": {"id": "acct-1", "display_name": "Owner"},
                "direct": state.direct.lock().unwrap().clone(),
            })
        }
        PairMode::Refuse(reason) => json!({"version": 1, "ok": false, "error": reason}),
        PairMode::TokenWithoutDirect => json!({"version": 1, "ok": true, "token": "leaked-token"}),
    };
    serde_json::to_vec(&response).map_err(|error| error.to_string())
}

struct Fixture {
    server: P2pServer,
    state: Arc<FixtureState>,
    code: String,
    direct: Value,
}

impl Fixture {
    async fn start(seed: u8, mode: PairMode) -> Self {
        let identity = P2pIdentity::from_bytes([seed; 32]);
        let state = Arc::new(FixtureState {
            mode,
            code: Mutex::new(String::new()),
            direct: Mutex::new(Value::Null),
            admitted: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
            hits: AtomicUsize::new(0),
        });
        let app = Router::new()
            .route("/hello", get(hello))
            .with_state(Arc::clone(&state));
        let gate_state = Arc::clone(&state);
        let pair_state = Arc::clone(&state);
        let server = P2pServer::start(
            &identity,
            EndpointOptions::loopback(),
            app,
            AdmissionGate::new(move |alpn, peer| match alpn {
                neha_p2p::ALPN_PAIR => true,
                neha_p2p::ALPN_HTTP => gate_state.admitted.lock().unwrap().contains(&peer),
                _ => false,
            }),
            Some(pair_handler(move |peer, frame| {
                let state = Arc::clone(&pair_state);
                async move { handle_pair(state, peer, frame).await }
            })),
        )
        .await
        .expect("the test server starts");
        let hints: Vec<SocketAddr> = server.addr().ip_addrs().copied().collect();
        assert!(!hints.is_empty(), "the loopback server publishes hints");
        let code = ConnectCodeV1::issue(
            &identity,
            ConnectCodeOptions {
                hints: hints.clone(),
                ..ConnectCodeOptions::default()
            },
            now_unix(),
        )
        .unwrap()
        .encode()
        .unwrap();
        let direct = json!({
            "endpoint_id": label(&identity),
            "hints": hints.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "relay_url": null,
            "ca_sha256": null,
            "qad_port": null,
            "relay_token": null,
            "cookie_name": "neha_session",
            "space_id": "space-1",
            "space_address": "direct-owner-test",
            "space_name": "Direct",
        });
        *state.code.lock().unwrap() = code.clone();
        *state.direct.lock().unwrap() = direct.clone();
        Self {
            server,
            state,
            code,
            direct,
        }
    }

    async fn finish(self) {
        self.server.shutdown().await.unwrap();
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

async fn send_raw(port: u16, request: &str) -> String {
    let mut tcp = TokioTcpStream::connect(("127.0.0.1", port))
        .await
        .expect("the bridge port accepts connections");
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tcp.read_to_end(&mut response).await.unwrap();
    String::from_utf8_lossy(&response).into_owned()
}

fn port_of(url: &str) -> u16 {
    url.rsplit_once(':').unwrap().1.parse().unwrap()
}

fn assert_port_closed(port: u16) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let result = TcpStream::connect_timeout(&addr, Duration::from_secs(2));
    assert!(result.is_err(), "port {port} must be released");
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test(flavor = "multi_thread")]
// The bridge lock is a std mutex held for the whole test on purpose: it
// serializes the tests that share the process-wide bridge and never leaves
// the test thread.
#[allow(clippy::await_holding_lock)]
async fn pairing_and_the_bridge_serve_the_space_through_the_exported_functions() {
    let _guard = bridge_lock();
    let fx = Fixture::start(11, PairMode::Accept).await;
    let dir = tempfile::tempdir().unwrap();
    let identity_path = dir.path().join("p2p-peer.key");
    let identity = identity_path.to_str().unwrap().to_owned();

    let paired = neha_p2p_ffi::pair_connect_code(
        fx.code.clone(),
        "  Pixel test  ".into(),
        identity.clone(),
        None,
    )
    .unwrap();
    let paired: Value = serde_json::from_str(&paired).unwrap();
    assert_eq!(paired["token"], TOKEN);
    assert_eq!(paired["account"]["display_name"], "Owner");
    assert_eq!(paired["computer"], Value::Null);
    let direct = paired["direct"].clone();
    assert_eq!(
        direct, fx.direct,
        "the direct target is passed through verbatim"
    );
    {
        let requests = fx.state.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request["version"], 1);
        assert_eq!(request["kind"], "client");
        assert_eq!(request["code"], fx.code);
        assert_eq!(request["device_name"], "Pixel test", "the name is trimmed");
        assert!(
            request.get("credential").is_none() && request.get("name").is_none(),
            "a client pair sends no computer-only fields: {request}"
        );
    }
    // Only the identity was written, and it is private.
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["p2p-peer.key"]);
    #[cfg(unix)]
    assert_eq!(mode_of(&identity_path), 0o600);

    let bridge: Value = serde_json::from_str(
        &neha_p2p_ffi::start_bridge(direct.to_string(), identity.clone()).unwrap(),
    )
    .unwrap();
    let url = bridge["url"].as_str().unwrap();
    let slug = P2pIdentity::from_bytes([11; 32]).slug16();
    let host = &url["http://".len()..];
    assert!(
        host.starts_with(&format!("neha-peer-{slug}.localhost:")),
        "{url}"
    );
    assert_eq!(
        bridge["peer_origin"],
        format!("https://{slug}.p2p.neha.invalid")
    );
    let gate_cookie = bridge["gate_cookie"].as_str().unwrap();
    assert!(
        gate_cookie.starts_with("_neha_bridge_gate="),
        "{gate_cookie}"
    );
    assert!(gate_cookie.contains("; Path=/; HttpOnly; SameSite=Strict"));
    let port = port_of(url);

    // The gate rejects a request without the cookie before any tunnel opens.
    let response = send_raw(
        port,
        &format!("GET /hello HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    assert_eq!(fx.state.hits.load(Ordering::Relaxed), 0);

    // With the cookie the request reaches the Space's router.
    let cookie = gate_cookie.split(';').next().unwrap();
    let response = send_raw(
        port,
        &format!(
            "GET /hello HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: session=abc; {cookie}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("bridge-ok"), "{response}");
    assert!(
        !response.contains("_neha_bridge_gate"),
        "the cookie stays upstream"
    );
    assert_eq!(fx.state.hits.load(Ordering::Relaxed), 1);

    let status: Value = serde_json::from_str(&neha_p2p_ffi::bridge_status()).unwrap();
    assert_eq!(status["running"], true);
    assert_eq!(status["url"], url);

    neha_p2p_ffi::stop_bridge();
    let status: Value = serde_json::from_str(&neha_p2p_ffi::bridge_status()).unwrap();
    assert_eq!(status, json!({"running": false}));
    assert_port_closed(port);
    // Stopping again is a no-op.
    neha_p2p_ffi::stop_bridge();

    fx.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
// The bridge lock is a std mutex held for the whole test on purpose: it
// serializes the tests that share the process-wide bridge and never leaves
// the test thread.
#[allow(clippy::await_holding_lock)]
async fn refusals_and_malformed_answers_surface_without_leaking_the_token() {
    let _guard = bridge_lock();
    let dir = tempfile::tempdir().unwrap();

    // Bad arguments fail before the identity file is created.
    let identity_path = dir.path().join("a.key");
    let identity = identity_path.to_str().unwrap().to_owned();
    assert!(matches!(
        neha_p2p_ffi::pair_connect_code(
            "https://x.example/#p2p=zz".into(),
            "Phone".into(),
            identity.clone(),
            None
        ),
        Err(neha_p2p_ffi::FfiError::InvalidConnectCode { .. })
    ));
    assert!(matches!(
        neha_p2p_ffi::pair_connect_code(unreachable_code(17), "  ".into(), identity.clone(), None),
        Err(neha_p2p_ffi::FfiError::InvalidArgument { .. })
    ));
    assert!(!identity_path.exists());

    let fx = Fixture::start(13, PairMode::Refuse("this pairing code was already used")).await;
    let error =
        neha_p2p_ffi::pair_connect_code(fx.code.clone(), "Phone".into(), identity.clone(), None)
            .unwrap_err();
    assert!(
        matches!(
            &error,
            neha_p2p_ffi::FfiError::PairingRefused { reason }
                if reason == "this pairing code was already used"
        ),
        "{error}"
    );
    #[cfg(unix)]
    assert_eq!(mode_of(&identity_path), 0o600, "the identity is private");
    fx.finish().await;

    let fx = Fixture::start(15, PairMode::TokenWithoutDirect).await;
    let error =
        neha_p2p_ffi::pair_connect_code(fx.code.clone(), "Phone".into(), identity.clone(), None)
            .unwrap_err();
    assert!(
        matches!(error, neha_p2p_ffi::FfiError::Protocol { .. }),
        "{error}"
    );
    assert!(!error.to_string().contains("leaked"), "{error}");
    fx.finish().await;
}

#[test]
fn bridge_lifecycle_and_forget_peer_manage_the_identity_files() {
    // This thread owns no tokio runtime, which is the Android calling path.
    let _guard = bridge_lock();
    let dir = tempfile::tempdir().unwrap();
    let identity_a = dir.path().join("a.key");
    let identity_b = dir.path().join("b.key");
    let a = identity_a.to_str().unwrap().to_owned();
    let b = identity_b.to_str().unwrap().to_owned();
    let target = |seed: u8| {
        json!({
            "endpoint_id": label(&P2pIdentity::from_bytes([seed; 32])),
            "hints": ["127.0.0.1:9"],
        })
        .to_string()
    };

    let status: Value = serde_json::from_str(&neha_p2p_ffi::bridge_status()).unwrap();
    assert_eq!(status, json!({"running": false}));
    let forgotten: Value =
        serde_json::from_str(&neha_p2p_ffi::forget_peer(a.clone()).unwrap()).unwrap();
    assert_eq!(
        forgotten,
        json!({"running": false, "identity_path": a, "identity_deleted": false}),
        "an absent identity is not an error"
    );

    let first: Value =
        serde_json::from_str(&neha_p2p_ffi::start_bridge(target(21), a.clone()).unwrap()).unwrap();
    assert!(identity_a.exists(), "the bridge created its identity");
    #[cfg(unix)]
    assert_eq!(mode_of(&identity_a), 0o600);
    let status: Value = serde_json::from_str(&neha_p2p_ffi::bridge_status()).unwrap();
    assert_eq!(status["running"], true);
    assert_eq!(status["url"], first["url"]);

    // Starting another bridge replaces the first and releases its port.
    let second: Value =
        serde_json::from_str(&neha_p2p_ffi::start_bridge(target(22), b.clone()).unwrap()).unwrap();
    assert_ne!(first["url"], second["url"]);
    let status: Value = serde_json::from_str(&neha_p2p_ffi::bridge_status()).unwrap();
    assert_eq!(status["url"], second["url"]);
    assert_port_closed(port_of(first["url"].as_str().unwrap()));

    // Forgetting another identity leaves the running bridge alone.
    let forgotten: Value =
        serde_json::from_str(&neha_p2p_ffi::forget_peer(a.clone()).unwrap()).unwrap();
    assert_eq!(forgotten["identity_deleted"], true);
    assert_eq!(forgotten["running"], true);
    assert_eq!(forgotten["url"], second["url"]);
    assert!(!identity_a.exists());
    let forgotten: Value =
        serde_json::from_str(&neha_p2p_ffi::forget_peer(a.clone()).unwrap()).unwrap();
    assert_eq!(
        forgotten["identity_deleted"], false,
        "the file was already gone"
    );

    // Forgetting the running bridge's identity stops it and deletes the file.
    let forgotten: Value =
        serde_json::from_str(&neha_p2p_ffi::forget_peer(b.clone()).unwrap()).unwrap();
    assert_eq!(
        forgotten,
        json!({"running": false, "identity_path": b, "identity_deleted": true})
    );
    assert!(!identity_b.exists());
    assert_port_closed(port_of(second["url"].as_str().unwrap()));
    assert_eq!(
        serde_json::from_str::<Value>(&neha_p2p_ffi::bridge_status()).unwrap(),
        json!({"running": false})
    );

    // A path that is a directory cannot be removed and is reported.
    let error = neha_p2p_ffi::forget_peer(dir.path().to_str().unwrap().to_owned()).unwrap_err();
    assert!(
        matches!(error, neha_p2p_ffi::FfiError::Identity { .. }),
        "{error}"
    );
    let error = neha_p2p_ffi::forget_peer(" ".into()).unwrap_err();
    assert!(matches!(
        error,
        neha_p2p_ffi::FfiError::InvalidArgument { .. }
    ));
    let error =
        neha_p2p_ffi::start_bridge(r#"{"endpoint_id": "bad"}"#.into(), b.clone()).unwrap_err();
    assert!(
        matches!(error, neha_p2p_ffi::FfiError::InvalidTarget { .. }),
        "{error}"
    );
    assert!(
        !identity_b.exists(),
        "a bad target never creates an identity"
    );
}

#[test]
fn a_renewed_relay_grant_reaches_the_running_bridge_of_its_space() {
    // This thread owns no tokio runtime, which is the Android calling path.
    let _guard = bridge_lock();
    let dir = tempfile::tempdir().unwrap();
    let identity_path = dir.path().join("a.key");
    let identity = identity_path.to_str().unwrap().to_owned();
    let grant = || {
        neha_p2p::PeerGrant::issue_until(
            &P2pIdentity::from_bytes([31; 32]).secret_key(),
            1_800_000_000 + 30 * 24 * 60 * 60,
            [3; 16],
        )
        .encode_token()
    };
    let relay_target = |seed: u8| {
        json!({
            "endpoint_id": label(&P2pIdentity::from_bytes([seed; 32])),
            "hints": ["127.0.0.1:9"],
            "relay_url": "https://relay.invalid:8443/",
            "qad_port": 443,
            "relay_token": grant(),
        })
        .to_string()
    };

    // Without a bridge there is nothing to apply to, and that is not an error.
    let answer: Value =
        serde_json::from_str(&neha_p2p_ffi::apply_relay_grant(relay_target(31), grant()).unwrap())
            .unwrap();
    assert_eq!(answer, json!({"updated": false, "reason": "no_bridge"}));
    // Only a grant is applied, and a refusal never echoes what was passed in.
    let error =
        neha_p2p_ffi::apply_relay_grant(relay_target(31), "static-relay-token".into()).unwrap_err();
    assert!(
        matches!(error, neha_p2p_ffi::FfiError::InvalidArgument { .. }),
        "{error}"
    );
    assert!(!error.to_string().contains("static-relay-token"), "{error}");
    // A grant other than the one the target saved never reaches the bridge.
    let other = neha_p2p::PeerGrant::issue_until(
        &P2pIdentity::from_bytes([31; 32]).secret_key(),
        1_800_000_000 + 30 * 24 * 60 * 60,
        [4; 16],
    )
    .encode_token();
    assert!(matches!(
        neha_p2p_ffi::apply_relay_grant(relay_target(31), other.clone()),
        Err(neha_p2p_ffi::FfiError::InvalidArgument { .. })
    ));
    let lan_only = json!({
        "endpoint_id": label(&P2pIdentity::from_bytes([31; 32])),
        "hints": ["127.0.0.1:9"],
    })
    .to_string();
    assert!(matches!(
        neha_p2p_ffi::apply_relay_grant(lan_only, grant()),
        Err(neha_p2p_ffi::FfiError::InvalidTarget { .. })
    ));

    // The running bridge takes the renewed grant in place: same bridge, no restart.
    let started: Value =
        serde_json::from_str(&neha_p2p_ffi::start_bridge(relay_target(31), identity).unwrap())
            .unwrap();
    let answer: Value =
        serde_json::from_str(&neha_p2p_ffi::apply_relay_grant(relay_target(31), grant()).unwrap())
            .unwrap();
    assert_eq!(answer, json!({"updated": true}));
    let status: Value = serde_json::from_str(&neha_p2p_ffi::bridge_status()).unwrap();
    assert_eq!(status["url"], started["url"]);
    assert_eq!(status["running"], true);
    // A grant for another Space never reaches this bridge.
    let answer: Value =
        serde_json::from_str(&neha_p2p_ffi::apply_relay_grant(relay_target(32), grant()).unwrap())
            .unwrap();
    assert_eq!(answer, json!({"updated": false, "reason": "another_space"}));
    neha_p2p_ffi::stop_bridge();
    assert_port_closed(port_of(started["url"].as_str().unwrap()));
}
