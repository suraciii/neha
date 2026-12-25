//! Computer update distribution through the real Space router: who may
//! download, what a source must prove before it is served, how a cache miss
//! becomes a `202`, and what a Desktop ticket authorizes.

use std::collections::{BTreeMap, HashMap};
use std::io::Read as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State as AxumState};
use axum::http::header::HOST;
use axum::http::{Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get as route_get;
use bytes::Bytes;
use ed25519_dalek::SigningKey;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha_crypto::release_manifest::{
    ReleaseArtifact, ReleaseManifest, UpdateManifestResponse, UpdateSourceKind,
    canonical_manifest_bytes, sign_manifest,
};
use neha_net::net::SecurityPolicy;
use neha_record_sql::store::AppendRequest;
use reqwest::Url;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;
use tower::ServiceExt as _;

use super::cache::DEFAULT_LIMIT_BYTES;
use super::source::Upstream as UpstreamClient;
use super::{
    ARTIFACT_PATH_PREFIX, CLI_ARTIFACT_KIND, CLIENT_ARTIFACT_KIND, ComputerUpdates,
    ComputerUpdatesConfig, DEFAULT_MANIFEST_TTL, DESKTOP_ARTIFACT_KIND, DESKTOP_PATH_PREFIX,
    MANIFEST_PATH, UpdateError,
};
use crate::home::Home;
use crate::server::test_support::TestSessionAuthority;
use crate::server::{DelegatedCredentialSource, DelegatedIdentity, SpaceServer};

const TARGET: &str = env!("NEHA_TARGET_TRIPLE");
const OTHER_TARGET: &str = if cfg!(target_arch = "x86_64") {
    "aarch64-apple-darwin"
} else {
    "x86_64-unknown-linux-gnu"
};
const ARTIFACT: &[u8] = b"neha release archive bytes";
const INSTALLER: &[u8] = b"desktop installer bytes";
const FEED: &[u8] = b"version: 9.9.9\nfiles:\n  - url: Neha-Setup-9.9.9.exe\n    sha512: abc\n";

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn artifact(filename: &str) -> ReleaseArtifact {
    ReleaseArtifact {
        filename: filename.to_owned(),
        sha256: sha256(ARTIFACT),
        size: ARTIFACT.len() as u64,
    }
}

fn manifest(target: &str) -> ReleaseManifest {
    ReleaseManifest {
        version: neha::build_info::APP_VERSION.to_owned(),
        build_id: "feedbeef0001".to_owned(),
        channel_version: 29,
        min_channel_version: 27,
        published_at: "2026-12-22T10:00:00Z".to_owned(),
        artifacts: BTreeMap::from([(
            format!("{target}/{CLI_ARTIFACT_KIND}"),
            artifact("neha-v9.9.9.tar.gz"),
        )]),
    }
}

/// A releases directory holding a signed manifest and its files.
fn releases_dir(root: &Path, key: &SigningKey, manifest: &ReleaseManifest) -> PathBuf {
    let dir = root.join("releases");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("manifest.json"),
        canonical_manifest_bytes(manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("manifest.json.sig"),
        format!("{}\n", sign_manifest(manifest, key).unwrap()),
    )
    .unwrap();
    std::fs::write(dir.join("neha-v9.9.9.tar.gz"), ARTIFACT).unwrap();
    std::fs::write(dir.join("latest.yml"), FEED).unwrap();
    std::fs::write(dir.join("Neha-Setup-9.9.9.exe"), INSTALLER).unwrap();
    dir
}

fn base_config(security: SecurityPolicy) -> ComputerUpdatesConfig {
    ComputerUpdatesConfig {
        releases_dir: None,
        operator_key: None,
        official_key: None,
        // A loopback port nothing listens on: a signed source that is
        // configured but unreachable, without any network access.
        upstream: Url::parse("http://127.0.0.1:9/releases/v9.9.9/").unwrap(),
        allow_trusted_space_build: false,
        cache_dir: None,
        cache_limit: DEFAULT_LIMIT_BYTES,
        manifest_ttl: DEFAULT_MANIFEST_TTL,
        security,
    }
}

/// A Space whose distributor is built from `config`, with one signed-in
/// Session per name in `members`.
struct Space {
    _home: tempfile::TempDir,
    server: Arc<SpaceServer>,
    root: PathBuf,
    sessions: HashMap<String, (Id, String)>,
}

async fn space_with(
    config: ComputerUpdatesConfig,
    members: &[&str],
    executable: Option<PathBuf>,
) -> Space {
    let upstream = UpstreamClient::new_for_test(config.security.clone()).unwrap();
    space_with_upstream(config, members, executable, upstream).await
}

async fn space_with_upstream(
    config: ComputerUpdatesConfig,
    members: &[&str],
    executable: Option<PathBuf>,
    upstream: UpstreamClient,
) -> Space {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().to_path_buf();
    let mut server = SpaceServer::open(
        Home::open_with_ticket_directory(home.path(), home.path().join("tickets")).unwrap(),
    )
    .await
    .unwrap();
    let mut sessions = HashMap::new();
    for (index, name) in members.iter().enumerate() {
        let subject = format!("test:{name}");
        let account = if index == 0 {
            server.provision_delegated_owner(&subject, name).await
        } else {
            server.provision_delegated_member(&subject, name).await
        }
        .unwrap();
        let token = format!("test-session-{}", Id::new());
        TestSessionAuthority::add(
            server.space_id.clone(),
            token.clone(),
            DelegatedIdentity {
                host_account_id: account.id,
                subject: server
                    .identity
                    .delegated_subject(account.id)
                    .await
                    .unwrap()
                    .unwrap_or_default(),
                display_name: (*name).to_owned(),
                host_session_id: Id::new(),
                kind: "test".to_owned(),
                name: String::new(),
                created_at: 0,
                last_seen: 0,
                credential_source: DelegatedCredentialSource::HostSession,
            },
        );
        sessions.insert((*name).to_owned(), (account.id, token));
    }
    server.computer_updates = ComputerUpdates::open_with_executable(
        config,
        &root,
        Arc::clone(&server.secrets),
        server.store.record(),
        TARGET,
        executable,
        upstream,
    )
    .unwrap();
    Space {
        _home: home,
        server: Arc::new(server),
        root,
        sessions,
    }
}

fn request(server: &SpaceServer, path: &str, headers: &[(&'static str, String)]) -> Request<Body> {
    let mut builder = Request::builder()
        .uri(path)
        .header(HOST, &server.browser_host)
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    for (name, value) in headers {
        builder = builder.header(*name, value);
    }
    builder.body(Body::empty()).unwrap()
}

async fn get(space: &Space, path: &str, headers: &[(&'static str, String)]) -> Response {
    space
        .server
        .router()
        .oneshot(request(&space.server, path, headers))
        .await
        .unwrap()
}

async fn body(response: Response) -> Vec<u8> {
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

fn cookie(space: &Space, member: &str) -> (&'static str, String) {
    (
        "cookie",
        format!(
            "{}={}",
            space.server.canonical_origin().cookie_name,
            space.sessions[member].1
        ),
    )
}

async fn record_computer(space: &Space, owner: Id, kind: &str) -> Id {
    let computer = Id::new();
    let draft = EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(owner),
        serde_json::json!({
            "computer": computer,
            "owner": owner,
            "kind": kind,
            "workspace": "/tmp/neha-computer-updates-test",
        }),
    );
    crate::server::test_support::append_for_test(
        &space.server,
        AppendRequest::new(Id::new(), format!("test:computer:{computer}"), vec![draft]),
    )
    .await
    .unwrap();
    computer
}

/// Records a Local Computer owned by `owner` and returns its Bearer header.
async fn paired_local_computer(space: &Space, owner: Id) -> (&'static str, String) {
    let computer = record_computer(space, owner, "local").await;
    let token = format!("test-computer-token-{}", Id::new());
    space
        .server
        .identity
        .record_computer_token(computer, &token)
        .await
        .unwrap();
    bearer(&token)
}

fn bearer(token: &str) -> (&'static str, String) {
    ("authorization", format!("Bearer {token}"))
}

/// Polls one route until it stops answering `202`, bounded.
async fn until_ready(space: &Space, path: &str, headers: &[(&'static str, String)]) -> Response {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let response = get(space, path, headers).await;
            if response.status() != StatusCode::ACCEPTED {
                return response;
            }
            space.server.computer_updates.wait_for_fills().await;
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the artifact lands in the cache")
}

#[tokio::test]
async fn a_paired_local_computer_or_an_owning_session_downloads_and_nobody_else_does() {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let root = tempfile::tempdir().unwrap();
    let releases = releases_dir(root.path(), &key, &manifest(TARGET));
    let mut config = base_config(SecurityPolicy::default());
    config.releases_dir = Some(releases.clone());
    config.operator_key = Some(key.verifying_key());
    let space = space_with(config, &["owner", "member"], None).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];

    // A recorded Local Computer's Bearer token needs no Cookie.
    let response = get(&space, MANIFEST_PATH, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let envelope: UpdateManifestResponse = serde_json::from_slice(&body(response).await).unwrap();
    assert_eq!(envelope.source_kind, UpdateSourceKind::Operator);
    assert!(envelope.signature.is_some());
    assert_eq!(
        envelope.signature.as_deref(),
        Some(
            std::fs::read_to_string(releases.join("manifest.json.sig"))
                .unwrap()
                .as_str()
        ),
        "the operator's original signature is the one clients verify"
    );
    assert_eq!(
        envelope
            .artifacts
            .get(&format!("{TARGET}/{CLI_ARTIFACT_KIND}"))
            .unwrap(),
        &format!("{ARTIFACT_PATH_PREFIX}{TARGET}/{CLI_ARTIFACT_KIND}")
    );

    // Nothing, an unknown token, and a token no Computer is recorded for.
    assert_eq!(
        get(&space, MANIFEST_PATH, &[]).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&space, MANIFEST_PATH, &[bearer("not-a-token")])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let orphan = format!("test-computer-token-{}", Id::new());
    space
        .server
        .identity
        .record_computer_token(Id::new(), &orphan)
        .await
        .unwrap();
    assert_eq!(
        get(&space, MANIFEST_PATH, &[bearer(&orphan)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    // A Hosted Worker never receives updates from the Space.
    let hosted = record_computer(&space, owner, "hosted").await;
    let hosted_token = format!("test-computer-token-{}", Id::new());
    space
        .server
        .identity
        .record_computer_token(hosted, &hosted_token)
        .await
        .unwrap();
    assert_eq!(
        get(&space, MANIFEST_PATH, &[bearer(&hosted_token)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // A signed-in Member who owns a Local Computer may; one who owns none,
    // a foreign site's Origin, and a signed-out cookie may not.
    assert_eq!(
        get(&space, MANIFEST_PATH, &[cookie(&space, "owner")])
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        get(&space, MANIFEST_PATH, &[cookie(&space, "member")])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let (cookie_name, cookie_value) = cookie(&space, "owner");
    assert_eq!(
        get(
            &space,
            MANIFEST_PATH,
            &[
                (cookie_name, cookie_value),
                ("origin", "https://evil.example".to_owned())
            ]
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(
            &space,
            MANIFEST_PATH,
            &[(
                "cookie",
                format!("{}=revoked", space.server.canonical_origin().cookie_name)
            )]
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn an_operator_release_is_served_only_after_its_bytes_match_the_signed_manifest() {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let other = SigningKey::from_bytes(&[9_u8; 32]);
    let root = tempfile::tempdir().unwrap();
    let releases = releases_dir(root.path(), &key, &manifest(TARGET));
    let mut config = base_config(SecurityPolicy::default());
    config.releases_dir = Some(releases.clone());
    config.operator_key = Some(key.verifying_key());
    let space = space_with(config, &["owner"], None).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];
    let artifact_path = format!("{ARTIFACT_PATH_PREFIX}{TARGET}/{CLI_ARTIFACT_KIND}");

    // A cache miss answers 202 at once; the fill verifies the archive
    // against the signed manifest before it is ever served.
    let response = get(&space, &artifact_path, &headers).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(
        response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("3")
    );
    let response = until_ready(&space, &artifact_path, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get("content-length")
            .and_then(|value| value.to_str().ok()),
        Some(ARTIFACT.len().to_string().as_str())
    );
    let etag = response
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(etag, format!("\"{}\"", sha256(ARTIFACT)));
    assert_eq!(body(response).await, ARTIFACT);

    // The second download is a cache hit and honours the validator.
    assert_eq!(
        get(&space, &artifact_path, &headers).await.status(),
        StatusCode::OK
    );
    let (name, value) = headers[0].clone();
    assert_eq!(
        get(
            &space,
            &artifact_path,
            &[(name, value), ("if-none-match", etag)]
        )
        .await
        .status(),
        StatusCode::NOT_MODIFIED
    );
    assert_eq!(
        get(
            &space,
            &format!("{ARTIFACT_PATH_PREFIX}{OTHER_TARGET}/{CLI_ARTIFACT_KIND}"),
            &headers
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // An archive that differs from its manifest is never served: with a cold
    // cache the fill refuses, and the refusal is remembered.
    std::fs::write(releases.join("neha-v9.9.9.tar.gz"), b"tampered").unwrap();
    let mut cold = base_config(SecurityPolicy::default());
    cold.releases_dir = Some(releases.clone());
    cold.operator_key = Some(key.verifying_key());
    cold.cache_dir = Some(root.path().join("fresh-cache"));
    let space = space_with(cold, &["owner"], None).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];
    assert_eq!(
        get(&space, &artifact_path, &headers).await.status(),
        StatusCode::ACCEPTED
    );
    space.server.computer_updates.wait_for_fills().await;
    assert_eq!(
        get(&space, &artifact_path, &headers).await.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "unverified bytes fail fast instead of polling forever"
    );

    // A manifest signed with a key this Space does not trust is refused.
    let mut config = base_config(SecurityPolicy::default());
    config.releases_dir = Some(releases);
    config.operator_key = Some(other.verifying_key());
    let space = space_with(config, &[], None).await;
    assert_eq!(
        get(&space, MANIFEST_PATH, &[]).await.status(),
        StatusCode::UNAUTHORIZED,
        "authentication still comes first"
    );
    assert!(matches!(
        space.server.computer_updates.manifest_response().await,
        Err(UpdateError::Source(_) | UpdateError::Upstream(_))
    ));
}

/// A loopback stand-in for an official release host.
struct Upstream {
    hits: AtomicUsize,
    manifest: Vec<u8>,
    signature: String,
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Redirects from one file name to an absolute URL.
    redirects: Mutex<BTreeMap<String, String>>,
    /// Artifact responses wait for this before they answer.
    open: watch::Sender<bool>,
    /// Manifest responses wait for this before they answer.
    manifest_open: watch::Sender<bool>,
    /// Signals that an artifact request reached the upstream.
    arrived: tokio::sync::Notify,
    /// Signals that the cold manifest request reached the upstream.
    manifest_arrived: tokio::sync::Notify,
    /// Delay after artifact headers, before the first body byte.
    body_delay: Mutex<Duration>,
    /// Optional barrier holding artifact bodies open after headers are sent.
    body_open: watch::Sender<bool>,
}

async fn serve_upstream(AxumState(state): AxumState<Arc<Upstream>>, uri: Uri) -> Response {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let name = uri
        .path()
        .trim_start_matches("/releases/v9.9.9/")
        .to_owned();
    if let Some(location) = state.redirects.lock().unwrap().get(&name).cloned() {
        return (StatusCode::FOUND, [("location", location)], Body::empty()).into_response();
    }
    let bytes = match name.as_str() {
        "manifest.json" => {
            state.manifest_arrived.notify_one();
            let mut open = state.manifest_open.subscribe();
            let _ = open.wait_for(|open| *open).await;
            state.manifest.clone()
        }
        "manifest.json.sig" => state.signature.clone().into_bytes(),
        _ => {
            let Some(bytes) = state.files.lock().unwrap().get(&name).cloned() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            state.arrived.notify_one();
            let mut open = state.open.subscribe();
            let _ = open.wait_for(|open| *open).await;
            let delay = *state.body_delay.lock().unwrap();
            if !delay.is_zero() || !*state.body_open.borrow() {
                let mut body_open = state.body_open.subscribe();
                let stream = futures_util::stream::once(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let _ = body_open.wait_for(|open| *open).await;
                    Ok::<Bytes, std::io::Error>(Bytes::from(bytes))
                });
                return Body::from_stream(stream).into_response();
            }
            bytes
        }
    };
    bytes.into_response()
}

async fn mock_upstream(key: &SigningKey, manifest: &ReleaseManifest) -> (Url, Arc<Upstream>) {
    let state = Arc::new(Upstream {
        hits: AtomicUsize::new(0),
        manifest: canonical_manifest_bytes(manifest).unwrap(),
        signature: sign_manifest(manifest, key).unwrap(),
        files: Mutex::new(BTreeMap::from([(
            "neha-v9.9.9.tar.gz".to_owned(),
            ARTIFACT.to_vec(),
        )])),
        redirects: Mutex::new(BTreeMap::new()),
        open: watch::channel(false).0,
        manifest_open: watch::channel(true).0,
        arrived: tokio::sync::Notify::new(),
        manifest_arrived: tokio::sync::Notify::new(),
        body_delay: Mutex::new(Duration::ZERO),
        body_open: watch::channel(true).0,
    });
    let app = Router::new()
        .fallback(route_get(serve_upstream))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    // The server runs until the test's runtime ends.
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    tokio::task::yield_now().await;
    (
        Url::parse(&format!("http://{address}/releases/v9.9.9/")).unwrap(),
        state,
    )
}

#[tokio::test]
async fn concurrent_first_downloads_share_one_guarded_upstream_fill() {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let (upstream, state) = mock_upstream(&key, &manifest(TARGET)).await;
    let mut config = base_config(SecurityPolicy::default());
    config.official_key = Some(key.verifying_key());
    config.upstream = upstream;
    let space = space_with(config, &["owner"], None).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];
    let artifact_path = format!("{ARTIFACT_PATH_PREFIX}{TARGET}/{CLI_ARTIFACT_KIND}");
    state.manifest_open.send_replace(false);

    // The manifest route follows the same non-blocking contract as artifacts:
    // a cold official source answers 202 with an empty body, then the same
    // request returns the verified envelope after the shared preheat.
    let pending =
        tokio::time::timeout(Duration::from_secs(1), get(&space, MANIFEST_PATH, &headers))
            .await
            .expect("a cold manifest never waits for upstream HTTP");
    assert_eq!(pending.status(), StatusCode::ACCEPTED);
    assert_eq!(
        pending
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("3")
    );
    assert!(body(pending).await.is_empty());

    // Six Computers ask at once while the upstream holds its manifest and
    // archive answers; every one still gets 202 without waiting on HTTP.
    let mut polls = Vec::new();
    for _ in 0..6 {
        let server = Arc::clone(&space.server);
        let request = request(&space.server, &artifact_path, &headers);
        polls.push(tokio::spawn(async move {
            server.router().oneshot(request).await.unwrap()
        }));
    }
    tokio::time::timeout(Duration::from_secs(1), async {
        for poll in polls {
            assert_eq!(poll.await.unwrap().status(), StatusCode::ACCEPTED);
        }
    })
    .await
    .expect("a cold official manifest never blocks the artifact route");
    state.manifest_arrived.notified().await;
    state.manifest_open.send_replace(true);
    state.arrived.notified().await;
    assert_eq!(
        state.hits.load(Ordering::SeqCst),
        3,
        "manifest, signature, one archive"
    );
    state.open.send_replace(true);
    for _ in 0..6 {
        let response = until_ready(&space, &artifact_path, &headers).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body(response).await, ARTIFACT);
    }
    assert_eq!(
        state.hits.load(Ordering::SeqCst),
        3,
        "cache hits never reach the upstream"
    );
    let response = get(&space, MANIFEST_PATH, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let envelope: UpdateManifestResponse = serde_json::from_slice(&body(response).await).unwrap();
    assert_eq!(envelope.source_kind, UpdateSourceKind::Official);
    assert!(envelope.signature.is_some());
}

#[tokio::test]
async fn a_slow_official_manifest_times_out_with_a_structured_refusal() {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let (upstream, state) = mock_upstream(&key, &manifest(TARGET)).await;
    state.manifest_open.send_replace(false);
    let mut config = base_config(SecurityPolicy::default());
    config.official_key = Some(key.verifying_key());
    config.upstream = upstream;
    let upstream = UpstreamClient::new_for_test_with_timeout(
        config.security.clone(),
        Duration::from_millis(250),
    )
    .unwrap();
    let space = space_with_upstream(config, &["owner"], None, upstream).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];

    let updates = Arc::clone(&space.server.computer_updates);
    let resolve = tokio::spawn(async move { updates.resolve_cli(TARGET).await });
    let result = tokio::time::timeout(Duration::from_secs(5), resolve)
        .await
        .expect("the total upstream deadline bounds command resolution")
        .unwrap();
    assert!(
        matches!(
            result,
            Err(UpdateError::Upstream(ref message)) if message.contains("timeout")
        ),
        "a dead mirror becomes a structured upstream timeout: {result:?}"
    );
    state.manifest_open.send_replace(true);

    // The failed preheat is cached for the manifest TTL, so the HTTP route
    // reports 503 instead of leaving the gateway to invent a 504.
    assert_eq!(
        get(&space, MANIFEST_PATH, &headers).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn a_slow_artifact_body_outlives_the_control_timeout_and_still_caches() {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let mut release = manifest(TARGET);
    for (filename, bytes) in [("latest.yml", FEED), ("Neha-Setup-9.9.9.exe", INSTALLER)] {
        release.artifacts.insert(
            format!("desktop/{filename}"),
            ReleaseArtifact {
                filename: filename.to_owned(),
                sha256: sha256(bytes),
                size: bytes.len() as u64,
            },
        );
    }
    let (upstream, state) = mock_upstream(&key, &release).await;
    state
        .files
        .lock()
        .unwrap()
        .insert("Neha-Setup-9.9.9.exe".to_owned(), INSTALLER.to_vec());
    state.open.send_replace(true);
    state.body_open.send_replace(false);
    *state.body_delay.lock().unwrap() = Duration::from_millis(600);
    let mut config = base_config(SecurityPolicy::default());
    config.official_key = Some(key.verifying_key());
    config.upstream = upstream;
    let upstream = UpstreamClient::new_for_test_with_timeouts(
        config.security.clone(),
        Duration::from_millis(400),
        Duration::from_secs(5),
    )
    .unwrap();
    let space = space_with_upstream(config, &["owner"], None, upstream).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];
    let desktop_path = format!("{DESKTOP_PATH_PREFIX}Neha-Setup-9.9.9.exe");
    // `resolve_desktop` starts warming the selected installer in the background,
    // so polling `GET` while `body_open` holds the body stream returns 202,
    // then 200 once the slow body finishes and caches.
    let desktop = space
        .server
        .computer_updates
        .resolve_desktop("slow-body", Some("x86_64-pc-windows-msvc"))
        .await
        .unwrap();
    assert_eq!(desktop.sha256, sha256(INSTALLER));
    let ticket = [bearer(&desktop.ticket)];
    assert_eq!(
        get(&space, &desktop_path, &ticket).await.status(),
        StatusCode::ACCEPTED
    );

    let cli_path = format!("{ARTIFACT_PATH_PREFIX}{TARGET}/{CLI_ARTIFACT_KIND}");
    assert_eq!(
        get(&space, &cli_path, &headers).await.status(),
        StatusCode::ACCEPTED
    );
    state.body_open.send_replace(true);
    tokio::time::timeout(
        Duration::from_secs(10),
        space.server.computer_updates.wait_for_fills(),
    )
    .await
    .expect("the slow CLI and Desktop bodies finish within their own budget");
    let response = get(&space, &cli_path, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await, ARTIFACT);

    let response = get(&space, &desktop_path, &ticket).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await, INSTALLER);
    assert_eq!(state.hits.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn a_redirect_out_of_https_to_a_private_address_is_refused_and_a_loopback_hop_is_followed() {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let mut manifest = manifest(TARGET);
    manifest.artifacts.insert(
        format!("{OTHER_TARGET}/{CLI_ARTIFACT_KIND}"),
        artifact("neha-hop.tar.gz"),
    );
    let (upstream, state) = mock_upstream(&key, &manifest).await;
    let address = upstream.host_str().unwrap().to_owned();
    let port = upstream.port().unwrap();
    state.redirects.lock().unwrap().insert(
        "neha-v9.9.9.tar.gz".to_owned(),
        "http://169.254.169.254/latest/meta".to_owned(),
    );
    state
        .files
        .lock()
        .unwrap()
        .insert("hop-target.bin".to_owned(), ARTIFACT.to_vec());
    state.redirects.lock().unwrap().insert(
        "neha-hop.tar.gz".to_owned(),
        format!("http://{address}:{port}/releases/v9.9.9/hop-target.bin"),
    );
    state.open.send_replace(true);
    let mut config = base_config(SecurityPolicy::default());
    config.official_key = Some(key.verifying_key());
    config.upstream = upstream;
    let space = space_with(config, &["owner"], None).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];

    // The private plain-HTTP hop is refused before any connection: the
    // archive never lands and the refusal is remembered.
    let refused = format!("{ARTIFACT_PATH_PREFIX}{TARGET}/{CLI_ARTIFACT_KIND}");
    assert_eq!(
        get(&space, &refused, &headers).await.status(),
        StatusCode::ACCEPTED
    );
    space.server.computer_updates.wait_for_fills().await;
    assert_eq!(
        get(&space, &refused, &headers).await.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "the redirected archive fails fast instead of polling forever"
    );

    // A hop back into the same explicit loopback release host is legitimate
    // and is followed, then verified like any other artifact. The second
    // target's CLI archive carries the hop: only `cli` keys are served.
    let hop = format!("{ARTIFACT_PATH_PREFIX}{OTHER_TARGET}/{CLI_ARTIFACT_KIND}");
    assert_eq!(
        get(&space, &hop, &headers).await.status(),
        StatusCode::ACCEPTED
    );
    let response = until_ready(&space, &hop, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await, ARTIFACT);
    assert_eq!(
        state.hits.load(Ordering::SeqCst),
        5,
        "manifest, signature, the refused archive, the hop, the hop target"
    );
}

#[tokio::test]
async fn a_desktop_feed_ticket_expires_tampers_and_traverses_nowhere() {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let root = tempfile::tempdir().unwrap();
    let mut release = manifest(TARGET);
    for (filename, bytes) in [("latest.yml", FEED), ("Neha-Setup-9.9.9.exe", INSTALLER)] {
        release.artifacts.insert(
            format!("desktop/{filename}"),
            ReleaseArtifact {
                filename: filename.to_owned(),
                sha256: sha256(bytes),
                size: bytes.len() as u64,
            },
        );
    }
    let releases = releases_dir(root.path(), &key, &release);
    let mut config = base_config(SecurityPolicy::default());
    config.releases_dir = Some(releases.clone());
    config.operator_key = Some(key.verifying_key());
    let space = space_with(config, &["owner"], None).await;
    let feed = format!("{DESKTOP_PATH_PREFIX}latest.yml");
    let installer = format!("{DESKTOP_PATH_PREFIX}Neha-Setup-9.9.9.exe");

    assert_eq!(
        get(&space, &feed, &[]).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(&space, &feed, &[bearer("v1.1800000000.AA.BB")])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let resolved = space
        .server
        .computer_updates
        .resolve_desktop("request-1", Some("x86_64-pc-windows-msvc"))
        .await
        .unwrap();
    assert_eq!(resolved.sha256, sha256(INSTALLER));
    let ticket = resolved.ticket;
    // Altering the authenticated payload invalidates the ticket.
    let mut parts: Vec<String> = ticket.split('.').map(str::to_owned).collect();
    parts[1] = "1700000000".to_owned();
    assert_eq!(
        get(&space, &feed, &[bearer(&parts.join("."))])
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
        "an expired ticket is refused"
    );
    let mut tampered = ticket.clone();
    tampered.replace_range(3..4, "9");
    assert_eq!(
        get(&space, &feed, &[bearer(&tampered)]).await.status(),
        StatusCode::UNAUTHORIZED,
        "an altered ticket is refused"
    );
    let mut foreign_config = base_config(SecurityPolicy::default());
    foreign_config.releases_dir = Some(releases.clone());
    foreign_config.operator_key = Some(key.verifying_key());
    let elsewhere = space_with(foreign_config, &["owner"], None).await;
    let foreign = elsewhere
        .server
        .computer_updates
        .resolve_desktop("request-elsewhere", Some("x86_64-pc-windows-msvc"))
        .await
        .unwrap()
        .ticket;
    assert_eq!(
        get(&space, &feed, &[bearer(&foreign)]).await.status(),
        StatusCode::UNAUTHORIZED,
        "another Space's ticket is refused"
    );

    // The ticket rides the Bearer header, the dedicated header, or the query.
    let response = get(&space, &feed, &[bearer(&ticket)]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        "text/yaml; charset=utf-8"
    );
    assert_eq!(body(response).await, FEED);
    let via_header = [("x-neha-update-ticket", ticket.clone())];
    let via_query: [(&str, String); 0] = [];
    let first = get(&space, &format!("{installer}?ticket={ticket}"), &via_header).await;
    assert!(
        matches!(first.status(), StatusCode::ACCEPTED | StatusCode::OK),
        "an installer either warms in the background or is already ready from resolve_desktop"
    );
    let response = until_ready(&space, &format!("{installer}?ticket={ticket}"), &via_query).await;
    assert_eq!(response.status(), StatusCode::OK);
    let disposition = response.headers()["content-disposition"].clone();
    assert_eq!(body(response).await, INSTALLER);
    assert_eq!(disposition, "attachment; filename=\"Neha-Setup-9.9.9.exe\"");

    // The ticket authorizes feed files only: no signed manifests, no path
    // traversal, and nothing the Desktop updater never asks for.
    for name in [
        "manifest.json",
        "manifest.json.sig",
        "..%2Fmanifest.json",
        "%2E%2E%2Freleases%2Fmanifest.json",
        "neha-v9.9.9.tar.gz",
        "latest-mac.yml",
    ] {
        let response = get(
            &space,
            &format!("{DESKTOP_PATH_PREFIX}{name}?ticket={ticket}"),
            &[],
        )
        .await;
        assert!(
            response.status().is_client_error(),
            "{name} must not be served (got {})",
            response.status()
        );
    }

    // A valid ticket never makes unbound bytes serveable: both a feed document
    // and an installer must match the signed manifest before a 200.
    std::fs::write(releases.join("latest.yml"), b"tampered feed").unwrap();
    std::fs::write(releases.join("Neha-Setup-9.9.9.exe"), b"tampered installer").unwrap();
    let mut cold_config = base_config(SecurityPolicy::default());
    cold_config.releases_dir = Some(releases);
    cold_config.operator_key = Some(key.verifying_key());
    cold_config.cache_dir = Some(root.path().join("cold-desktop-cache"));
    let cold = space_with(cold_config, &["owner"], None).await;
    let cold_ticket = cold
        .server
        .computer_updates
        .resolve_desktop("request-cold", Some("x86_64-pc-windows-msvc"))
        .await
        .unwrap()
        .ticket;
    assert_eq!(
        get(&cold, &feed, &[bearer(&cold_ticket)]).await.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a feed document with the wrong digest is never served"
    );
    let first = get(&cold, &format!("{installer}?ticket={cold_ticket}"), &[])
        .await
        .status();
    assert!(
        matches!(
            first,
            StatusCode::ACCEPTED | StatusCode::SERVICE_UNAVAILABLE
        ),
        "a tampered installer either starts filling or already failed fast, got {first}"
    );
    cold.server.computer_updates.wait_for_fills().await;
    assert_eq!(
        get(&cold, &format!("{installer}?ticket={cold_ticket}"), &[])
            .await
            .status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "an installer with the wrong digest fails fast instead of polling forever"
    );
}

#[test]
fn a_desktop_release_needs_declared_files_and_exactly_one_installer() {
    let release = super::source::SignedRelease {
        kind: UpdateSourceKind::Operator,
        manifest: manifest(TARGET),
        signature: Some("signature".to_owned()),
    };
    assert!(
        matches!(
            super::desktop_artifacts(&release),
            Err(UpdateError::NoArtifact { .. })
        ),
        "a CLI-only release has no Desktop feed"
    );
    let mut files = BTreeMap::from([(
        "latest.yml".to_owned(),
        ReleaseArtifact {
            filename: "latest.yml".to_owned(),
            sha256: sha256(FEED),
            size: FEED.len() as u64,
        },
    )]);
    assert!(
        matches!(
            super::desktop_installer(&files, None),
            Err(UpdateError::NoArtifact { .. })
        ),
        "a feed without an installer cannot pin expected_sha256"
    );
    files.insert(
        "Neha-Setup-9.9.9.exe".to_owned(),
        ReleaseArtifact {
            filename: "Neha-Setup-9.9.9.exe".to_owned(),
            sha256: sha256(INSTALLER),
            size: INSTALLER.len() as u64,
        },
    );
    files.insert(
        "Neha-9.9.9-mac-arm64.zip".to_owned(),
        ReleaseArtifact {
            filename: "Neha-9.9.9-mac-arm64.zip".to_owned(),
            sha256: sha256(b"mac-arm64"),
            size: 9,
        },
    );
    files.insert(
        "Neha-9.9.9-mac-x64.zip".to_owned(),
        ReleaseArtifact {
            filename: "Neha-9.9.9-mac-x64.zip".to_owned(),
            sha256: sha256(b"mac-x64"),
            size: 7,
        },
    );
    assert!(
        matches!(
            super::desktop_installer(&files, None),
            Err(UpdateError::Source(_))
        ),
        "multiple installers are ambiguous without a target and fail closed"
    );
    assert_eq!(
        super::desktop_installer(&files, Some("x86_64-pc-windows-msvc"))
            .unwrap()
            .0,
        "Neha-Setup-9.9.9.exe"
    );
    assert_eq!(
        super::desktop_installer(&files, Some("aarch64-apple-darwin"))
            .unwrap()
            .0,
        "Neha-9.9.9-mac-arm64.zip"
    );
    assert_eq!(
        super::desktop_installer(&files, Some("x86_64-apple-darwin"))
            .unwrap()
            .0,
        "Neha-9.9.9-mac-x64.zip"
    );
    // When both .zip and .dmg exist for macOS arm64, prefer .zip for auto-update.
    files.insert(
        "Neha-9.9.9-mac-arm64.dmg".to_owned(),
        ReleaseArtifact {
            filename: "Neha-9.9.9-mac-arm64.dmg".to_owned(),
            sha256: sha256(b"mac-arm64-dmg"),
            size: 13,
        },
    );
    assert_eq!(
        super::desktop_installer(&files, Some("aarch64-apple-darwin"))
            .unwrap()
            .0,
        "Neha-9.9.9-mac-arm64.zip"
    );
    // A single Windows installer must fail closed for a non-Windows target.
    let windows_only = BTreeMap::from([(
        "Neha-Setup-9.9.9.exe".to_owned(),
        ReleaseArtifact {
            filename: "Neha-Setup-9.9.9.exe".to_owned(),
            sha256: sha256(INSTALLER),
            size: INSTALLER.len() as u64,
        },
    )]);
    assert!(
        matches!(
            super::desktop_installer(&windows_only, Some("aarch64-apple-darwin")),
            Err(UpdateError::NoArtifact { .. })
        ),
        "a Windows-only manifest must not match macOS"
    );
    assert!(
        matches!(
            super::desktop_installer(&windows_only, Some("x86_64-unknown-linux-gnu")),
            Err(UpdateError::NoArtifact { .. })
        ),
        "a Windows-only manifest must not match Linux"
    );
}

#[tokio::test]
async fn the_space_build_is_distributed_only_when_allowed_and_only_to_its_own_architecture() {
    // Without the switch and without any signed source there is nothing.
    let space = space_with(base_config(SecurityPolicy::default()), &[], None).await;
    assert_eq!(
        get(&space, MANIFEST_PATH, &[]).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(matches!(
        space.server.computer_updates.manifest_response().await,
        Err(UpdateError::NoSource)
    ));

    // A tiny stand-in for the Space executable.
    let executable_dir = tempfile::tempdir().unwrap();
    let executable = executable_dir.path().join("neha");
    let binary = b"#!/bin/sh\necho neha 9.9.9\n".to_vec();
    std::fs::write(&executable, &binary).unwrap();
    let mut allowed = base_config(SecurityPolicy::default());
    allowed.allow_trusted_space_build = true;
    let space = space_with(allowed, &["owner"], Some(executable.clone())).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];

    // The manifest is a 202 until the one background pack lands.
    let response = until_ready(&space, MANIFEST_PATH, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let envelope: UpdateManifestResponse = serde_json::from_slice(&body(response).await).unwrap();
    assert_eq!(envelope.source_kind, UpdateSourceKind::TrustedSpaceBuild);
    assert_eq!(
        envelope.signature, None,
        "the Space's own build carries no signature"
    );
    let keys: Vec<String> = envelope.manifest.artifacts.keys().cloned().collect();
    assert_eq!(
        keys,
        vec![format!("{TARGET}/{CLI_ARTIFACT_KIND}")],
        "only the Space's own architecture is offered"
    );
    let expected = envelope.manifest.artifacts.values().next().unwrap().clone();

    let resolved = space
        .server
        .computer_updates
        .resolve_cli(TARGET)
        .await
        .unwrap();
    assert!(
        resolved.ready,
        "the pack filled the cache before publishing"
    );
    assert_eq!(resolved.sha256, expected.sha256);
    assert_eq!(
        resolved.envelope.source_kind,
        UpdateSourceKind::TrustedSpaceBuild
    );
    assert!(matches!(
        space
            .server
            .computer_updates
            .resolve_cli(OTHER_TARGET)
            .await,
        Err(UpdateError::NoArtifact { .. })
    ));

    // The archive mirrors the official layout: one `neha` with mode 0755
    // under `neha-<version>-<target>/`, holding the executable's bytes.
    let response = get(
        &space,
        &format!("{ARTIFACT_PATH_PREFIX}{TARGET}/{CLI_ARTIFACT_KIND}"),
        &headers,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/gzip");
    let archive = body(response).await;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
    let mut entries = tar.entries().unwrap();
    let mut entry = entries.next().unwrap().unwrap();
    assert_eq!(
        entry.header().entry_type(),
        tar::EntryType::Regular,
        "the archive carries no link or device"
    );
    assert_eq!(entry.header().mode().unwrap(), 0o755);
    let expected_path = format!("neha-{}-{}/neha", neha::build_info::APP_VERSION, TARGET);
    let path = entry.path().unwrap().to_path_buf();
    assert_eq!(
        path.to_str().unwrap(),
        expected_path,
        "one entry, at the root"
    );
    let mut contents = Vec::new();
    entry.read_to_end(&mut contents).unwrap();
    assert_eq!(sha256(&contents), sha256(&binary));
    assert!(entries.next().is_none(), "exactly one entry");
    assert_eq!(expected.sha256, sha256(&archive));
    assert_eq!(expected.size, archive.len() as u64);

    // A broken operator manifest falls back to the Space's own build.
    let broken_dir = tempfile::tempdir().unwrap();
    let releases = releases_dir(broken_dir.path(), &key_pair(9), &manifest(TARGET));
    std::fs::write(releases.join("manifest.json.sig"), "garbage").unwrap();
    let mut fallback = base_config(SecurityPolicy::default());
    fallback.allow_trusted_space_build = true;
    fallback.releases_dir = Some(releases);
    fallback.operator_key = Some(key_pair(9).verifying_key());
    fallback.cache_dir = Some(space.root.join("fallback-cache"));
    let space = space_with(fallback, &["owner"], Some(executable)).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];
    let response = until_ready(&space, MANIFEST_PATH, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let envelope: UpdateManifestResponse = serde_json::from_slice(&body(response).await).unwrap();
    assert_eq!(envelope.source_kind, UpdateSourceKind::TrustedSpaceBuild);
}

#[tokio::test]
async fn desktop_and_client_artifacts_are_excluded_from_cli_manifest_and_cli_locate() {
    let dir = tempfile::tempdir().unwrap();
    let key = key_pair(12);
    let cache_dir = dir.path().join("cache");
    let mut release = manifest(TARGET);
    // Every non-CLI namespace a signed release carries: the Desktop feed, the
    // public client installers, and a client entry spelling the CLI kind,
    // which its reserved target must still refuse.
    let foreign: [(String, &str, &[u8]); 5] = [
        (
            format!("{DESKTOP_ARTIFACT_KIND}/Neha-2026.12.1-arm64.dmg"),
            "Neha-2026.12.1-arm64.dmg",
            b"desktop-installer-payload",
        ),
        (
            format!("{CLIENT_ARTIFACT_KIND}/macos-arm64"),
            "Neha-2026.12.1-mac-arm64.dmg",
            b"client-installer-arm64",
        ),
        (
            format!("{CLIENT_ARTIFACT_KIND}/macos-x64"),
            "Neha-2026.12.1-mac-x64.dmg",
            b"client-installer-x64",
        ),
        (
            format!("{CLIENT_ARTIFACT_KIND}/android"),
            "Neha-2026.12.1-release.apk",
            b"client-installer-android",
        ),
        (
            format!("{CLIENT_ARTIFACT_KIND}/{CLI_ARTIFACT_KIND}"),
            "neha-v9.9.9.tar.gz",
            ARTIFACT,
        ),
    ];
    for (key, filename, bytes) in &foreign {
        release.artifacts.insert(
            key.clone(),
            ReleaseArtifact {
                filename: (*filename).to_owned(),
                sha256: sha256(bytes),
                size: bytes.len() as u64,
            },
        );
    }
    let releases = releases_dir(dir.path(), &key, &release);
    for (_, filename, bytes) in &foreign {
        std::fs::write(releases.join(filename), bytes).unwrap();
    }

    let mut config = base_config(SecurityPolicy::default());
    config.releases_dir = Some(releases);
    config.operator_key = Some(key.verifying_key());
    config.cache_dir = Some(cache_dir.clone());
    let space = space_with(config, &["owner"], None).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];

    let response = until_ready(&space, MANIFEST_PATH, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let envelope: UpdateManifestResponse = serde_json::from_slice(&body(response).await).unwrap();
    let cli_key = format!("{TARGET}/{CLI_ARTIFACT_KIND}");
    assert_eq!(
        envelope.artifacts.keys().collect::<Vec<_>>(),
        [&cli_key],
        "the CLI download map names only CLI archives"
    );
    assert_eq!(
        envelope.artifacts[&cli_key],
        format!("{ARTIFACT_PATH_PREFIX}{cli_key}"),
        "the CLI archive still resolves on this Space's own origin"
    );
    assert_eq!(
        envelope.manifest.artifacts.keys().collect::<Vec<_>>(),
        release.artifacts.keys().collect::<Vec<_>>(),
        "the signed manifest is served verbatim; its signature covers every entry"
    );

    // No non-CLI key downloads through the CLI artifact route, and none
    // starts a background fill: the cache stays empty after every refusal.
    for (key, _, _) in &foreign {
        let path = format!("{ARTIFACT_PATH_PREFIX}{key}");
        assert_eq!(
            get(&space, &path, &headers).await.status(),
            StatusCode::NOT_FOUND,
            "{path} must not be served through the CLI artifact route"
        );
    }
    space.server.computer_updates.wait_for_fills().await;
    assert_eq!(
        std::fs::read_dir(&cache_dir).unwrap().count(),
        0,
        "a refused key fills nothing"
    );

    // The same route still serves the CLI archive, which is what fills.
    let cli = format!("{ARTIFACT_PATH_PREFIX}{cli_key}");
    let response = until_ready(&space, &cli, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await, ARTIFACT);
    assert!(
        std::fs::read_dir(&cache_dir).unwrap().count() > 0,
        "the CLI fill writes the cache the empty check above read"
    );
}

#[tokio::test]
async fn a_client_entry_is_refused_before_a_cold_official_source_is_preheated() {
    let key = key_pair(13);
    let installer = "Neha-2026.12.1-mac-arm64.dmg";
    let mut release = manifest(TARGET);
    release.artifacts.insert(
        format!("{CLIENT_ARTIFACT_KIND}/macos-arm64"),
        ReleaseArtifact {
            filename: installer.to_owned(),
            sha256: sha256(INSTALLER),
            size: INSTALLER.len() as u64,
        },
    );
    let (upstream, state) = mock_upstream(&key, &release).await;
    state
        .files
        .lock()
        .unwrap()
        .insert(installer.to_owned(), INSTALLER.to_vec());
    state.open.send_replace(true);
    let mut config = base_config(SecurityPolicy::default());
    config.official_key = Some(key.verifying_key());
    config.upstream = upstream;
    let space = space_with(config, &["owner"], None).await;
    let (owner, _) = space.sessions["owner"].clone();
    let headers = [paired_local_computer(&space, owner).await];

    // A cold official source answers `202` while it preheats for a CLI
    // request; a client entry is refused outright instead, so no upstream
    // request is ever made on its behalf.
    for refused in [
        format!("{CLIENT_ARTIFACT_KIND}/macos-arm64"),
        format!("{CLIENT_ARTIFACT_KIND}/{CLI_ARTIFACT_KIND}"),
    ] {
        let path = format!("{ARTIFACT_PATH_PREFIX}{refused}");
        assert_eq!(
            get(&space, &path, &headers).await.status(),
            StatusCode::NOT_FOUND,
            "{path} is refused before any source is consulted"
        );
    }
    space.server.computer_updates.wait_for_fills().await;
    assert_eq!(
        state.hits.load(Ordering::SeqCst),
        0,
        "a refused request reaches no source"
    );

    // The CLI archive still preheats the cold source and then lands.
    let cli = format!("{ARTIFACT_PATH_PREFIX}{TARGET}/{CLI_ARTIFACT_KIND}");
    assert_eq!(
        get(&space, &cli, &headers).await.status(),
        StatusCode::ACCEPTED
    );
    let response = until_ready(&space, &cli, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body(response).await, ARTIFACT);
    assert!(state.hits.load(Ordering::SeqCst) > 0);
}

#[test]
fn computer_updates_env_falls_back_to_legacy_allow_self_binary() {
    use super::source::{ALLOW_TRUSTED_SPACE_BUILD_ENV, ComputerUpdatesEnv};

    let from_pairs = |pairs: &[(&str, &str)]| {
        ComputerUpdatesEnv::from_env_lookup(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| std::ffi::OsString::from(value))
        })
    };

    let legacy = from_pairs(&[("NEHA_COMPUTER_ALLOW_SELF_BINARY", "1")]);
    assert_eq!(legacy.allow_trusted_space_build.as_deref(), Some("1"));
    let config = ComputerUpdatesConfig::from_values(&legacy, SecurityPolicy::default()).unwrap();
    assert!(config.allow_trusted_space_build);

    let canonical_wins = from_pairs(&[
        (ALLOW_TRUSTED_SPACE_BUILD_ENV, "0"),
        ("NEHA_COMPUTER_ALLOW_SELF_BINARY", "1"),
    ]);
    assert_eq!(
        canonical_wins.allow_trusted_space_build.as_deref(),
        Some("0")
    );
    let config =
        ComputerUpdatesConfig::from_values(&canonical_wins, SecurityPolicy::default()).unwrap();
    assert!(!config.allow_trusted_space_build);
}

fn key_pair(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}
