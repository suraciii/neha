//! Shared integration-test harness for `neha-space/tests/it`.
//!
//! Centralizes Space startup, loopback HTTP client, WebSocket framing and
//! command transport (`ws`), Space-specific scripted Model wrappers (`model`),
//! and thin Worker Supervisor helpers built on `neha-supervisor-client`'s
//! `FakeSupervisor`.

pub(crate) mod model;
pub(crate) mod ws;

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse as _;
use neha::id::Id;
use neha_space::home::Home;
use neha_space::{Running, ServerError};
use neha_supervisor_client::test_support::FakeSupervisor;
use serde_json::json;

/// One process-wide loopback HTTP client for test helpers.
///
/// Using an empty root cert store skips loading and parsing `/etc/ssl/certs`
/// (~150 root CAs) on Linux while still failing closed on any HTTPS request.
pub(crate) fn http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("loopback HTTP client")
    });
    &CLIENT
}

/// One process-wide loopback HTTP client that does not follow redirects.
pub(crate) fn no_redirect_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .tls_certs_only(std::iter::empty())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("loopback no-redirect HTTP client")
    });
    &CLIENT
}

/// Opens a home whose local ticket stays inside this test's directory.
pub(crate) fn test_home(root: &std::path::Path) -> Home {
    test_home_in(root, &root.join("config"))
}

/// Opens a test home that shares `config` with other test Spaces.
pub(crate) fn test_home_in(root: &std::path::Path, config: &std::path::Path) -> Home {
    neha_space::test_support::server::open_home_with_ticket_directory(root, config).unwrap()
}

/// Starts a Space on a home, waiting while the previous Space still holds it.
///
/// A stop releases the home lock when the last server handle drops; that can
/// trail the stop by a moment while a connection or queue task finishes. A
/// real restart is a new process, which never overlaps the old one; the
/// fixture waits the same way instead of racing the previous Space's teardown.
pub(crate) async fn start(home: Home, port: u16) -> Result<Running, ServerError> {
    const WAIT: Duration = Duration::from_secs(10);
    let deadline = Instant::now() + WAIT;
    loop {
        match neha_space::test_support::server::start_fast_for_test(home.clone(), port).await {
            Err(ServerError::HomeLock(neha_space::HomeLockError::Busy))
                if Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(running) => {
                return Ok(running);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Starts a Space on a home whose Web Push delivery may reach a loopback fake
/// device.
pub(crate) async fn start_with_loopback_push(
    home: Home,
    port: u16,
) -> Result<Running, ServerError> {
    const WAIT: Duration = Duration::from_secs(10);
    let deadline = Instant::now() + WAIT;
    loop {
        match neha_space::test_support::server::start_fast_with_loopback_push_for_test(
            home.clone(),
            port,
        )
        .await
        {
            Err(ServerError::HomeLock(neha_space::HomeLockError::Busy))
                if Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(running) => {
                return Ok(running);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Rebuilds every canonical projection table from the retained record through
/// the explicit offline helper, certifying the projection markers. Integration
/// tests that seed historical events through raw `Store::append` use this
/// before reopening a Space, since runtime open no longer replays events.
pub(crate) async fn rebuild_projections_offline(home: &Home) {
    let mut connection = <sqlx::SqliteConnection as sqlx::Connection>::connect(&format!(
        "sqlite://{}",
        home.db_path().display()
    ))
    .await
    .expect("the Space database opens");
    let mut transaction = sqlx::Connection::begin(&mut connection).await.unwrap();
    neha_record_sql::store::projection_metadata::rebuild_projections_in_tx(
        &mut neha_record_sql::db::DbExec::Sqlite(&mut transaction),
    )
    .await
    .expect("the offline projection rebuild succeeds");
    transaction.commit().await.unwrap();
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut connection)
        .await;
    let _ = sqlx::Connection::close(connection).await;
}

/// Starts a fresh Space in a temporary directory.
pub(crate) async fn running() -> (tempfile::TempDir, Running, String) {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let running = start(home, 0).await.unwrap();
    (dir, running, String::new())
}

/// Starts a fresh Space whose `config.toml` is written first.
pub(crate) async fn running_with_config(config: &str) -> (tempfile::TempDir, Running, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let running = start(test_home(dir.path()), 0).await.unwrap();
    (dir, running, String::new())
}

/// The worker token a fake Supervisor receives, by Computer.
pub(crate) type WorkerTokens = Arc<Mutex<Vec<(Id, String)>>>;

/// A fake Supervisor: it records each worker's token and starts nothing.
///
/// The test connects the worker's own channel, so a screen action reaches a
/// fake worker the test answers instead of a container.
pub(crate) async fn worker_supervisor() -> (String, WorkerTokens, tokio::task::JoinHandle<()>) {
    let tokens: WorkerTokens = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&tokens);
    let supervisor = FakeSupervisor::builder()
        .on_create(move |call| {
            let recorded = Arc::clone(&recorded);
            async move {
                let computer: Id = serde_json::from_value(call.body["computer"].clone()).unwrap();
                let token = call.body["token"].as_str().unwrap().to_owned();
                recorded.lock().unwrap().push((computer, token));
                Json(json!({"container": "fake-worker"})).into_response()
            }
        })
        .start()
        .await;
    (supervisor.url().to_owned(), tokens, supervisor.into_task())
}

/// A fake Supervisor whose Worker image pull the test scripts.
///
/// Mode `0` answers the Local Supervisor's `503 image_pulling` wait, mode `1`
/// answers the failed pull's coded `502`, mode `2` accepts the create, and
/// mode `3` answers an ordinary create failure with no image code. Mode `4`
/// holds the create until the test releases it, then accepts it; mode `5`
/// answers the coded failure once and then holds the next create the same way.
/// Every create records its Worker token, so the test can connect the worker's
/// own channel and answer a screen action without a container.
pub(crate) struct PullingSupervisor {
    pub(crate) url: String,
    pub(crate) tokens: WorkerTokens,
    pub(crate) mode: Arc<AtomicU16>,
    pub(crate) create_held: Arc<tokio::sync::Notify>,
    pub(crate) release_create: Arc<tokio::sync::Notify>,
    pub(crate) task: tokio::task::JoinHandle<()>,
}

pub(crate) async fn pulling_worker_supervisor() -> PullingSupervisor {
    let tokens: WorkerTokens = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&tokens);
    let mode = Arc::new(AtomicU16::new(0));
    let served = Arc::clone(&mode);
    let create_held = Arc::new(tokio::sync::Notify::new());
    let held = Arc::clone(&create_held);
    let release_create = Arc::new(tokio::sync::Notify::new());
    let release = Arc::clone(&release_create);
    let failed_once = Arc::new(AtomicBool::new(false));
    let failed_once_for_create = Arc::clone(&failed_once);

    let supervisor = FakeSupervisor::builder()
        .on_create(move |call| {
            let recorded = Arc::clone(&recorded);
            let served = Arc::clone(&served);
            let held = Arc::clone(&held);
            let release = Arc::clone(&release);
            let failed_once = Arc::clone(&failed_once_for_create);
            async move {
                let computer: Id = serde_json::from_value(call.body["computer"].clone()).unwrap();
                let token = call.body["token"].as_str().unwrap().to_owned();
                recorded.lock().unwrap().push((computer, token));
                match served.load(Ordering::SeqCst) {
                    0 => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(header::RETRY_AFTER, "0.05")],
                        Json(json!({
                            "error": "the Worker image is being pulled; retry in a moment",
                            "code": "image_pulling",
                        })),
                    )
                        .into_response(),
                    1 => (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({
                            "error": "the registry refused the image",
                            "code": "image_pull_failed",
                        })),
                    )
                        .into_response(),
                    2 => (
                        StatusCode::CREATED,
                        Json(json!({"container": "fake-worker"})),
                    )
                        .into_response(),
                    4 => {
                        held.notify_one();
                        release.notified().await;
                        (
                            StatusCode::CREATED,
                            Json(json!({"container": "fake-worker"})),
                        )
                            .into_response()
                    }
                    5 => {
                        if !failed_once.swap(true, Ordering::SeqCst) {
                            (
                                StatusCode::BAD_GATEWAY,
                                Json(json!({
                                    "error": "the registry refused the image",
                                    "code": "image_pull_failed",
                                })),
                            )
                                .into_response()
                        } else {
                            held.notify_one();
                            release.notified().await;
                            (
                                StatusCode::CREATED,
                                Json(json!({"container": "fake-worker"})),
                            )
                                .into_response()
                        }
                    }
                    _ => (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error": "the Supervisor is not ready"})),
                    )
                        .into_response(),
                }
            }
        })
        .start()
        .await;

    PullingSupervisor {
        url: supervisor.url().to_owned(),
        tokens,
        mode,
        create_held,
        release_create,
        task: supervisor.into_task(),
    }
}

/// Starts a Space whose Hosted Computers run in workers.
pub(crate) async fn worker_running() -> (
    tempfile::TempDir,
    Running,
    String,
    WorkerTokens,
    tokio::task::JoinHandle<()>,
) {
    let (supervisor, tokens, task) = worker_supervisor().await;
    worker_running_with_supervisor(supervisor, tokens, task).await
}

/// Starts a worker-backed Space around an already running fake Supervisor.
pub(crate) async fn worker_running_with_supervisor(
    supervisor: String,
    tokens: WorkerTokens,
    task: tokio::task::JoinHandle<()>,
) -> (
    tempfile::TempDir,
    Running,
    String,
    WorkerTokens,
    tokio::task::JoinHandle<()>,
) {
    let directory = tempfile::tempdir().unwrap();
    let running = neha_space::test_support::server::start_fast_with_worker_config_for_test(
        test_home(directory.path()),
        0,
        Some(
            neha_space::workers::WorkerConfig::for_test(
                supervisor,
                "supervisor-secret",
                false,
                Duration::from_secs(3600),
            )
            // The screen fixtures observe the manager's first decision; the
            // production one-second floor only adds latency to each of them.
            .with_reconcile_interval(Duration::from_millis(20)),
        ),
    )
    .await
    .unwrap();
    (directory, running, String::new(), tokens, task)
}
