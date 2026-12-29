//! Real TCP fixtures shared by the Gateway integration tests.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use ipnet::IpNet;
use neha::id::Id;
use neha_gateway::{
    ClusterNode, ClusterSnapshot, Config, MemoryDirectory, RunningGateway, SpacePlacement,
    serve_with_directory, serve_with_directory_and_tls,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

pub const SECRET: &[u8] = b"gateway-test-secret";
pub const DOMAIN: &str = "neha.example";
pub const SPACE: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

/// Builds a signer reading the operating system clock, as the Gateway does.
pub fn live_signer(secret: impl Into<Vec<u8>>) -> neha::cluster::GatewaySignature {
    neha::cluster::GatewaySignature::with_clock_fn(
        secret,
        Arc::new(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
                .unwrap_or_default()
        }),
    )
}

/// Test-only CA and server certificate for `127.0.0.1` / `localhost`.
const TEST_CA_DER: &[u8] = include_bytes!("../fixtures/tls/ca.der");
const TEST_SERVER_CERT_DER: &[u8] = include_bytes!("../fixtures/tls/server.der");
const TEST_SERVER_KEY_DER: &[u8] = include_bytes!("../fixtures/tls/server.key.der");

pub struct TestServer {
    pub addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn server(router: Router) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    TestServer { addr, task }
}

pub async fn gateway(
    roots: Vec<TestServer>,
    snapshot: ClusterSnapshot,
) -> (RunningGateway, Arc<MemoryDirectory>, Vec<TestServer>) {
    gateway_with_options(roots, snapshot, Vec::new(), Duration::from_secs(300)).await
}

pub async fn gateway_with_options(
    roots: Vec<TestServer>,
    snapshot: ClusterSnapshot,
    trusted_proxies: Vec<IpNet>,
    websocket_idle_timeout: Duration,
) -> (RunningGateway, Arc<MemoryDirectory>, Vec<TestServer>) {
    let directory = Arc::new(MemoryDirectory::default());
    directory.set(snapshot);
    let config = test_config(
        roots.iter().map(|root| root.addr.to_string()).collect(),
        trusted_proxies,
        websocket_idle_timeout,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    (running, directory, roots)
}

pub async fn gateway_with_response_header_timeout(
    roots: Vec<TestServer>,
    snapshot: ClusterSnapshot,
    response_header_timeout: Duration,
) -> (RunningGateway, Arc<MemoryDirectory>, Vec<TestServer>) {
    let directory = Arc::new(MemoryDirectory::default());
    directory.set(snapshot);
    let mut config = test_config(
        roots.iter().map(|root| root.addr.to_string()).collect(),
        Vec::new(),
        Duration::from_secs(300),
    );
    config.response_header_timeout = response_header_timeout;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    (running, directory, roots)
}

pub async fn gateway_with_config(
    config: Config,
    snapshot: ClusterSnapshot,
) -> (RunningGateway, Arc<MemoryDirectory>) {
    gateway_with_config_and_tls(config, snapshot, None).await
}

pub async fn gateway_with_config_and_tls(
    config: Config,
    snapshot: ClusterSnapshot,
    tls: Option<rustls::ClientConfig>,
) -> (RunningGateway, Arc<MemoryDirectory>) {
    let directory = Arc::new(MemoryDirectory::default());
    directory.set(snapshot);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = match tls {
        Some(tls) => serve_with_directory_and_tls(config, listener, directory.clone(), tls)
            .await
            .unwrap(),
        None => serve_with_directory(config, listener, directory.clone())
            .await
            .unwrap(),
    };
    (running, directory)
}

pub fn base_config(root_upstreams: Vec<String>) -> Config {
    Config {
        domain: DOMAIN.to_owned(),
        root_upstreams,
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: std::time::Duration::from_millis(750),
        cold_wake_timeout: std::time::Duration::from_secs(2),
        response_header_timeout: std::time::Duration::from_secs(30),
        refresh_interval: std::time::Duration::from_secs(300),
        websocket_idle_timeout: std::time::Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: std::time::Duration::from_secs(10),
    }
}

fn test_config(
    root_upstreams: Vec<String>,
    trusted_proxies: Vec<IpNet>,
    websocket_idle_timeout: Duration,
) -> Config {
    Config {
        trusted_proxies,
        websocket_idle_timeout,
        ..base_config(root_upstreams)
    }
}

pub async fn single_space_gateway(
    roots: Vec<TestServer>,
    snapshot: ClusterSnapshot,
) -> (RunningGateway, Arc<MemoryDirectory>, Vec<TestServer>) {
    let directory = Arc::new(MemoryDirectory::default());
    directory.set(snapshot);
    let config = Config {
        root_upstreams: roots.iter().map(|root| root.addr.to_string()).collect(),
        single_space_address: Some("default".to_owned()),
        public_pages_origin: None,
        refresh_interval: std::time::Duration::from_secs(1),
        ..base_config(Vec::new())
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    (running, directory, roots)
}

pub fn node(addr: SocketAddr, draining: bool) -> ClusterNode {
    node_in_pool("default", addr, draining)
}

pub fn node_in_pool(compute_pool: &str, addr: SocketAddr, draining: bool) -> ClusterNode {
    ClusterNode {
        pod_id: Uuid::new_v4(),
        addr,
        draining,
        compute_pool: compute_pool.to_owned(),
    }
}

pub fn placement(id: Id, owner: Option<SocketAddr>) -> SpacePlacement {
    placement_in_pool("default", id, owner)
}

pub fn placement_in_pool(compute_pool: &str, id: Id, owner: Option<SocketAddr>) -> SpacePlacement {
    placement_in_pool_with_pod(compute_pool, id, owner, None)
}

pub fn placement_with_pod(
    id: Id,
    owner: Option<SocketAddr>,
    owner_pod: Option<Uuid>,
) -> SpacePlacement {
    placement_in_pool_with_pod("default", id, owner, owner_pod)
}

pub fn placement_in_pool_with_pod(
    compute_pool: &str,
    id: Id,
    owner: Option<SocketAddr>,
    owner_pod: Option<Uuid>,
) -> SpacePlacement {
    SpacePlacement {
        id,
        owner,
        owner_pod,
        active: true,
        compute_pool: compute_pool.to_owned(),
    }
}

/// Terminates TLS with the fixture certificate and tunnels raw bytes to
/// `backend`, mirroring an L4 load balancer in front of a compute-pool Gateway.
pub async fn tls_terminator(backend: SocketAddr) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = TlsAcceptor::from(std::sync::Arc::new(tls_server_config()));
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                let Ok(mut upstream) = tokio::net::TcpStream::connect(backend).await else {
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut tls, &mut upstream).await;
            });
        }
    });
    TestServer { addr, task }
}

/// A TLS client configuration that trusts only the fixture's test CA.
pub fn tls_client_config() -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(TEST_CA_DER.to_vec()))
        .expect("the fixture CA is valid");
    rustls::ClientConfig::builder_with_provider(test_crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("the test provider supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn tls_server_config() -> rustls::ServerConfig {
    let cert = CertificateDer::from(TEST_SERVER_CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(TEST_SERVER_KEY_DER.to_vec()));
    rustls::ServerConfig::builder_with_provider(test_crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("the test provider supports the default TLS versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .expect("the fixture certificate and key match")
}

fn test_crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

pub fn snapshot(nodes: Vec<ClusterNode>, spaces: Vec<SpacePlacement>) -> ClusterSnapshot {
    snapshot_at("space", nodes, spaces)
}

pub fn snapshot_at(
    address: &str,
    nodes: Vec<ClusterNode>,
    spaces: Vec<SpacePlacement>,
) -> ClusterSnapshot {
    let mut active = HashMap::new();
    let mut by_id = HashMap::new();
    for space in spaces {
        if space.active {
            active.insert(address.to_owned(), space.clone());
        }
        by_id.insert(space.id, space);
    }
    ClusterSnapshot {
        active,
        by_id,
        nodes,
    }
}
