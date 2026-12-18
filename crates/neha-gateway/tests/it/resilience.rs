//! Gateway recovery from stalled directory reads and fatal task exits.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use futures_util::future::BoxFuture;
use neha::id::Id;
use neha_gateway::{
    ClusterDirectory, ClusterNode, DirectoryError, SpacePlacement, serve_with_directory,
};
use tokio::net::TcpListener;

use crate::support::base_config;

/// A directory whose membership reads can stall or panic on demand.
struct FaultyDirectory {
    nodes: Mutex<Vec<ClusterNode>>,
    stall: AtomicBool,
    panic_on_read: AtomicBool,
}

impl FaultyDirectory {
    fn new() -> Self {
        Self {
            nodes: Mutex::new(Vec::new()),
            stall: AtomicBool::new(false),
            panic_on_read: AtomicBool::new(false),
        }
    }

    fn stall(&self) {
        self.stall.store(true, Ordering::SeqCst);
    }

    fn recover(&self) {
        self.stall.store(false, Ordering::SeqCst);
    }

    fn panic_on_read(&self) {
        self.panic_on_read.store(true, Ordering::SeqCst);
    }
}

impl ClusterDirectory for FaultyDirectory {
    fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
        let stall = self.stall.load(Ordering::SeqCst);
        let panic_on_read = self.panic_on_read.load(Ordering::SeqCst);
        let nodes = self.nodes.lock().expect("directory lock").clone();
        Box::pin(async move {
            if stall {
                std::future::pending::<()>().await;
            }
            assert!(!panic_on_read, "injected directory refresh failure");
            Ok(nodes)
        })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        _address: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(async { Ok(None) })
    }

    fn lookup_space_by_id(
        &self,
        _id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(async { Ok(None) })
    }
}

async fn probe(client: &reqwest::Client, addr: std::net::SocketAddr, path: &str) -> StatusCode {
    client
        .get(format!("http://{addr}{path}"))
        .send()
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn a_stalled_directory_refresh_times_out_releases_the_lock_and_recovers() {
    let directory = Arc::new(FaultyDirectory::new());
    let mut config = base_config(Vec::new());
    config.refresh_interval = Duration::from_secs(300);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    let client = reqwest::Client::new();

    // Age the initial snapshot past the readiness grace so /readyz can only
    // recover through a successful refresh.
    gateway.age_snapshot_for_test(Duration::from_secs(16));
    assert_eq!(
        probe(&client, gateway.addr, "/readyz").await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        probe(&client, gateway.addr, "/healthz").await,
        StatusCode::OK
    );

    directory.stall();
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(6), gateway.refresh()).await;
    let elapsed = started.elapsed();
    tokio::time::resume();
    assert!(
        result.is_ok(),
        "the directory refresh must time out within 5s, before the 6s test deadline"
    );
    let error = result
        .unwrap()
        .expect_err("a stalled directory read must fail the refresh");
    assert!(
        error.to_string().contains("timed out"),
        "unexpected refresh error: {error}"
    );
    // Paused-clock wakeups can fire a few milliseconds before the nominal
    // deadline when a timer wheel slot rounds down.
    assert!(
        elapsed >= Duration::from_millis(4_900),
        "the refresh failed before the 5s directory bound: {elapsed:?}"
    );
    assert_eq!(
        probe(&client, gateway.addr, "/readyz").await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        probe(&client, gateway.addr, "/healthz").await,
        StatusCode::OK
    );

    directory.recover();
    tokio::time::timeout(Duration::from_secs(1), gateway.refresh())
        .await
        .expect("the refresh lock is released after the timeout")
        .expect("the recovered directory refresh succeeds");
    assert_eq!(
        probe(&client, gateway.addr, "/readyz").await,
        StatusCode::OK
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_panicking_refresh_task_wakes_wait_fatal_and_fails_healthz() {
    let directory = Arc::new(FaultyDirectory::new());
    let mut config = base_config(Vec::new());
    config.refresh_interval = Duration::from_millis(10);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut gateway = serve_with_directory(config, listener, directory.clone())
        .await
        .unwrap();
    let client = reqwest::Client::new();
    assert_eq!(
        probe(&client, gateway.addr, "/healthz").await,
        StatusCode::OK
    );
    assert_eq!(
        probe(&client, gateway.addr, "/readyz").await,
        StatusCode::OK
    );

    directory.panic_on_read();
    let reason = tokio::time::timeout(Duration::from_secs(2), gateway.wait_fatal())
        .await
        .expect("a panicking refresh task must resolve wait_fatal");
    assert!(
        reason.contains("refresh"),
        "wait_fatal must name the refresh task, got {reason:?}"
    );
    assert_eq!(
        probe(&client, gateway.addr, "/healthz").await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        probe(&client, gateway.addr, "/readyz").await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    gateway.shutdown().await;
}
