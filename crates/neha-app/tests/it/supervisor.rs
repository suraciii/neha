//! `neha supervisor` startup: the exit code and message the desktop launcher
//! reads when this machine cannot host container Workers.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::get;
use serde_json::json;
use tokio::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_neha");

/// Runs `neha supervisor` with the settings that would otherwise leak in from
/// the developer's shell.
async fn run_supervisor(arguments: &[&str]) -> std::process::Output {
    let mut command = Command::new(BIN);
    command
        .arg("supervisor")
        .args(arguments)
        .env_remove("NEHA_SUPERVISOR_TOKEN")
        .env_remove("NEHA_SUPERVISOR_BIND")
        .env_remove("NEHA_BRIDGE_BIND")
        .env_remove("NEHA_BRIDGE_PORT")
        .env_remove("NEHA_WORKER_IMAGE")
        .env_remove("NEHA_WORKER_VOLUME_PREFIX")
        .env_remove("NEHA_LOCAL_SUPERVISOR_NETWORK")
        .env_remove("NEHA_WORKER_CPUS")
        .env_remove("NEHA_WORKER_MEMORY")
        .env_remove("NEHA_WORKER_PIDS")
        .env_remove("NEHA_WORKER_SHM_SIZE")
        .env_remove("DOCKER_HOST")
        .env_remove("NEHA_LOG")
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .expect("the Supervisor did not refuse in time")
        .expect("the Supervisor could not start")
}

#[tokio::test]
async fn a_missing_token_refuses_startup_with_exit_two() {
    let output = run_supervisor(&[]).await;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("NEHA_SUPERVISOR_TOKEN"), "{stderr}");
}

#[tokio::test]
async fn an_old_docker_api_refuses_startup_with_exit_two() {
    let app = Router::new().route(
        "/version",
        get(|| async { Json(json!({"ApiVersion": "1.44", "Version": "24.0.9"})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = format!("http://{address}");
    let output = run_supervisor(&["--token", "secret", "--docker-host", &endpoint]).await;
    task.abort();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("1.44"), "{stderr}");
    assert!(stderr.contains("1.45"), "{stderr}");
    assert!(stderr.contains("upgrade"), "{stderr}");
}

#[tokio::test]
async fn an_unreachable_docker_endpoint_refuses_startup_with_exit_two() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let endpoint = format!("http://127.0.0.1:{port}");
    let output = run_supervisor(&["--token", "secret", "--docker-host", &endpoint]).await;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not be reached"), "{stderr}");
    assert!(stderr.contains("DOCKER_HOST"), "{stderr}");
}
