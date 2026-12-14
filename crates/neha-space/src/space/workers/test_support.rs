//! Fixtures shared by the Worker and fleet-manager unit tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::{get, post};
use neha::id::Id;
use serde_json::{Value, json};

use super::{ManagerSpawn, ManagerState, ManagerTask};
use crate::workers::{WorkerConfig, WorkerRuntime};

/// Closes a Space opened by [`manager_space`] without a background manager.
pub(crate) async fn close_space(server: &crate::server::SpaceServer) {
    server.store.drain().await;
    server.store.checkpoint().await.unwrap();
}

/// Opens a Space with one Hosted Computer the manager can decide on.
pub(crate) async fn manager_space(
    supervisor: String,
) -> (
    tempfile::TempDir,
    Arc<crate::server::SpaceServer>,
    Arc<WorkerRuntime>,
    WorkerConfig,
    Id,
) {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = Arc::new(crate::server::SpaceServer::open(home).await.unwrap());
    let config = WorkerConfig::for_test(supervisor, "secret", false, Duration::from_secs(3600));
    let runtime = WorkerRuntime::new(config.clone()).unwrap();
    let computer = Id::new();
    server.state.write().unwrap().computers.insert(
        computer,
        serde_json::from_value(json!({
            "id": computer,
            "owner": Id::new(),
            "kind": "hosted",
            "online": false,
            "workspace": format!("workspaces/{computer}"),
            "name": "Desktop",
            "sharing": "exclusive",
            "space": false,
        }))
        .unwrap(),
    );
    (directory, server, runtime, config, computer)
}

/// The calls the fake Supervisor recorded for one operation on a Computer.
pub(crate) fn recorded_operations(
    calls: &Arc<Mutex<Vec<String>>>,
    operation: &str,
    computer: Id,
) -> usize {
    let expected = format!("{operation} {computer}");
    calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| **call == expected)
        .count()
}

/// A fake Supervisor that records every create and action.
///
/// Creates and actions succeed, so a test observes exactly the calls a
/// manager tick made. A reset status read answers "none"; the reset POST
/// loses its answer, which is the unknown result the manager hands off to
/// the background reconciliation.
pub(crate) async fn recording_supervisor()
-> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let created = Arc::clone(&calls);
    let acted = Arc::clone(&calls);
    let app = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(body): Json<Value>| {
                let created = Arc::clone(&created);
                async move {
                    let computer = body["computer"].as_str().unwrap_or_default().to_owned();
                    created.lock().unwrap().push(format!("create {computer}"));
                    Json(json!({"container": "fake-worker"}))
                }
            }),
        )
        .route(
            "/v1/workers/{computer}/{action}",
            post(
                move |axum::extract::Path((computer, action)): axum::extract::Path<(
                    String,
                    String,
                )>| {
                    let acted = Arc::clone(&acted);
                    async move {
                        acted.lock().unwrap().push(format!("{action} {computer}"));
                        axum::http::StatusCode::NO_CONTENT
                    }
                },
            ),
        )
        .route(
            "/v1/workers/{computer}/reset",
            get(|| async { Json(json!({"state": "none", "generation": 0})) }).post(|| async {
                (
                    axum::http::StatusCode::BAD_GATEWAY,
                    Json(json!({"error": "the write landed; the answer was lost"})),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}"), calls, task)
}

/// Runs one manager tick for a Computer and applies its outcome the way
/// the manager loop does.
pub(crate) async fn run_manager_tick(
    state: &mut ManagerState,
    manager: &ManagerSpawn<'_>,
    tasks: &mut tokio::task::JoinSet<ManagerTask>,
    server: &crate::server::SpaceServer,
    computer: Id,
) {
    assert!(state.spawn_computer(
        manager,
        tasks,
        computer,
        format!("workspaces/{computer}"),
        false,
        false,
    ));
    let Ok((task, joined)) = tasks
        .join_next_with_id()
        .await
        .expect("the manager task ends")
    else {
        panic!("the manager task panicked");
    };
    let owed = state.finish_task(task);
    assert!(owed.is_none(), "the tick unexpectedly owed a follow-up");
    let ManagerTask::Computer(outcome) = joined else {
        panic!("expected a Computer outcome");
    };
    state.apply(server, manager.config, outcome);
}
