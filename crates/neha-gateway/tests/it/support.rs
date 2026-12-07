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
    serve_with_directory,
};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub const SECRET: &[u8] = b"gateway-test-secret";
pub const DOMAIN: &str = "neha.example";
pub const SPACE: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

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

fn test_config(
    root_upstreams: Vec<String>,
    trusted_proxies: Vec<IpNet>,
    websocket_idle_timeout: Duration,
) -> Config {
    Config {
        domain: DOMAIN.to_owned(),
        root_upstreams,
        single_space_address: None,
        secret: SECRET.to_vec(),
        trusted_proxies,
        connect_timeout: std::time::Duration::from_millis(750),
        response_header_timeout: std::time::Duration::from_secs(30),
        refresh_interval: std::time::Duration::from_secs(300),
        websocket_idle_timeout,
        unknown_rate_limit: 2,
        unknown_rate_window: std::time::Duration::from_secs(10),
    }
}

pub async fn single_space_gateway(
    roots: Vec<TestServer>,
    snapshot: ClusterSnapshot,
) -> (RunningGateway, Arc<MemoryDirectory>, Vec<TestServer>) {
    let directory = Arc::new(MemoryDirectory::default());
    directory.set(snapshot);
    let config = Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: roots.iter().map(|root| root.addr.to_string()).collect(),
        single_space_address: Some("default".to_owned()),
        secret: SECRET.to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: std::time::Duration::from_millis(750),
        response_header_timeout: std::time::Duration::from_secs(30),
        refresh_interval: std::time::Duration::from_secs(1),
        websocket_idle_timeout: std::time::Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: std::time::Duration::from_secs(10),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    (running, directory, roots)
}

pub fn node(addr: SocketAddr, draining: bool) -> ClusterNode {
    ClusterNode {
        pod_id: Uuid::new_v4(),
        addr,
        draining,
    }
}

pub fn placement(id: Id, owner: Option<SocketAddr>) -> SpacePlacement {
    SpacePlacement {
        id,
        owner,
        active: true,
    }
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
