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
pub(crate) use neha_blob::test_fake_s3::{FakeS3, FakeStore};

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
    // Mirror the production sync condition so a disabled feature with no
    // archive rows never reads the ledger, while an enabled feature, an
    // in-flight/archived row, or an unknown ledger still converges.
    let archive_needed = server
        .store
        .archives()
        .workspace_archive_policy()
        .is_active()
        || manager.runtime.has_workspace_archive_transfer_rows()
        || manager.runtime.archive_ledger_unknown();
    if archive_needed {
        crate::space::workers::archive::sync(server, manager.runtime).await;
    }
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

/// One archive request the fake Supervisor recorded.
#[derive(Clone, Debug)]
pub(crate) struct FakeArchiveRequest {
    pub(crate) computer: String,
    pub(crate) generation: i64,
    pub(crate) workspace: String,
    pub(crate) url: String,
    pub(crate) headers: std::collections::BTreeMap<String, String>,
}

/// One restore request the fake Supervisor recorded.
#[derive(Clone, Debug)]
pub(crate) struct FakeRestoreRequest {
    pub(crate) computer: String,
    pub(crate) generation: i64,
    pub(crate) workspace: String,
    pub(crate) token: String,
    pub(crate) download_url: String,
    pub(crate) download_headers: std::collections::BTreeMap<String, String>,
    pub(crate) sha256: String,
}

#[derive(Clone, Debug)]
struct FakeTransfer {
    state: &'static str,
    generation: u64,
    sha256: Option<String>,
    bytes: Option<u64>,
}

impl Default for FakeTransfer {
    fn default() -> Self {
        Self {
            state: "none",
            generation: 0,
            sha256: None,
            bytes: None,
        }
    }
}

/// The fake Supervisor's mutable state and recorded requests.
#[derive(Default)]
pub(crate) struct FakeSupervisorState {
    pvc: std::collections::HashMap<String, bool>,
    pods: std::collections::HashSet<String>,
    archives: std::collections::HashMap<String, FakeTransfer>,
    restores: std::collections::HashMap<String, FakeTransfer>,
    pub(crate) archive_requests: Vec<FakeArchiveRequest>,
    pub(crate) restore_requests: Vec<FakeRestoreRequest>,
    pub(crate) restored_objects: std::collections::HashMap<String, Vec<u8>>,
    archive_supported: bool,
    archive_cancel_supported: bool,
    archive_cancel_failure: Option<u16>,
    restore_supported: bool,
    delete_conflicts: bool,
    /// When set, an archive POST answers with a transient 503 before accepting.
    archive_post_unavailable_once: bool,
    /// When set, DELETE answers with this status without touching the PVC.
    delete_failure: Option<u16>,
}

/// A scriptable fake Supervisor covering Worker lifecycle plus archive and
/// restore transfers.
#[derive(Clone)]
pub(crate) struct FakeSupervisor {
    pub(crate) url: String,
    pub(crate) calls: Arc<Mutex<Vec<String>>>,
    pub(crate) state: Arc<Mutex<FakeSupervisorState>>,
}

impl FakeSupervisor {
    pub(crate) fn state(&self) -> std::sync::MutexGuard<'_, FakeSupervisorState> {
        self.state.lock().unwrap()
    }

    pub(crate) fn set_pvc(&self, computer: Id, present: bool) {
        let mut state = self.state();
        if present {
            state.pvc.insert(computer.to_string(), true);
        } else {
            state.pvc.remove(&computer.to_string());
            state.archives.remove(&computer.to_string());
            state.restores.remove(&computer.to_string());
        }
    }

    pub(crate) fn set_restore_supported(&self, supported: bool) {
        self.state().restore_supported = supported;
    }

    pub(crate) fn set_archive_supported(&self, supported: bool) {
        self.state().archive_supported = supported;
    }

    pub(crate) fn set_archive_cancel_supported(&self, supported: bool) {
        self.state().archive_cancel_supported = supported;
    }

    pub(crate) fn set_archive_cancel_failure(&self, status: Option<u16>) {
        self.state().archive_cancel_failure = status;
    }

    pub(crate) fn set_delete_conflicts(&self, conflicts: bool) {
        self.state().delete_conflicts = conflicts;
    }

    pub(crate) fn set_delete_failure(&self, status: Option<u16>) {
        self.state().delete_failure = status;
    }

    pub(crate) fn seed_archive(&self, computer: Id, generation: u64, state: &'static str) {
        let mut inner = self.state();
        inner.pvc.insert(computer.to_string(), true);
        inner.archives.insert(
            computer.to_string(),
            FakeTransfer {
                state,
                generation,
                sha256: None,
                bytes: None,
            },
        );
    }

    pub(crate) fn seed_archive_complete(
        &self,
        computer: Id,
        generation: u64,
        sha256: String,
        bytes: u64,
    ) {
        let mut inner = self.state();
        inner.pvc.insert(computer.to_string(), true);
        inner.archives.insert(
            computer.to_string(),
            FakeTransfer {
                state: "complete",
                generation,
                sha256: Some(sha256),
                bytes: Some(bytes),
            },
        );
    }

    pub(crate) fn seed_restore_complete(&self, computer: Id, generation: u64, present: bool) {
        let mut inner = self.state();
        if present {
            inner.pvc.insert(computer.to_string(), true);
        }
        inner.restores.insert(
            computer.to_string(),
            FakeTransfer {
                state: "complete",
                generation,
                sha256: None,
                bytes: None,
            },
        );
    }

    pub(crate) fn set_archive_post_unavailable_once(&self, unavailable: bool) {
        self.state().archive_post_unavailable_once = unavailable;
    }

    pub(crate) fn seed_restore(
        &self,
        computer: Id,
        generation: u64,
        state: &'static str,
        present: bool,
    ) {
        let mut inner = self.state();
        if present {
            inner.pvc.insert(computer.to_string(), true);
        }
        inner.restores.insert(
            computer.to_string(),
            FakeTransfer {
                state,
                generation,
                sha256: None,
                bytes: None,
            },
        );
    }

    pub(crate) fn archive_state(&self, computer: Id) -> (&'static str, u64) {
        let inner = self.state();
        inner
            .archives
            .get(&computer.to_string())
            .map_or(("none", 0), |transfer| {
                (transfer.state, transfer.generation)
            })
    }

    pub(crate) fn restore_state(&self, computer: Id) -> (&'static str, u64) {
        let inner = self.state();
        inner
            .restores
            .get(&computer.to_string())
            .map_or(("none", 0), |transfer| {
                (transfer.state, transfer.generation)
            })
    }

    pub(crate) fn fail_archive(&self, computer: Id) {
        if let Some(transfer) = self.state().archives.get_mut(&computer.to_string()) {
            transfer.state = "failed";
        }
    }

    pub(crate) fn fail_restore(&self, computer: Id) {
        if let Some(transfer) = self.state().restores.get_mut(&computer.to_string()) {
            transfer.state = "failed";
        }
    }

    pub(crate) fn archive_request(&self, computer: Id) -> Option<FakeArchiveRequest> {
        self.state()
            .archive_requests
            .iter()
            .rev()
            .find(|request| request.computer == computer.to_string())
            .cloned()
    }

    pub(crate) fn restore_request(&self, computer: Id) -> Option<FakeRestoreRequest> {
        self.state()
            .restore_requests
            .iter()
            .rev()
            .find(|request| request.computer == computer.to_string())
            .cloned()
    }

    pub(crate) fn restored_object(&self, computer: Id) -> Option<Vec<u8>> {
        self.state()
            .restored_objects
            .get(&computer.to_string())
            .cloned()
    }

    /// Runs the archive Job's upload: PUTs the bytes to the presigned URL with
    /// the signed headers and records the termination-log metadata.
    pub(crate) async fn complete_archive(&self, computer: Id, bytes: &[u8]) {
        let request = self
            .archive_request(computer)
            .expect("the Space posted an archive request");
        let client = reqwest::Client::new();
        let mut put = client.put(&request.url).body(bytes.to_vec());
        for (name, value) in &request.headers {
            put = put.header(name, value);
        }
        let response = put.send().await.expect("the fake S3 accepts the upload");
        assert!(
            response.status().is_success(),
            "the presigned upload answered {}",
            response.status()
        );
        let sha256 = neha::blob::digest(bytes);
        let mut inner = self.state();
        inner.archives.insert(
            computer.to_string(),
            FakeTransfer {
                state: "complete",
                generation: u64::try_from(request.generation).unwrap(),
                sha256: Some(sha256),
                bytes: Some(bytes.len() as u64),
            },
        );
    }

    /// Runs the archive Job's upload but records a wrong byte count so the
    /// Space's S3 HEAD verification fails.
    pub(crate) async fn complete_archive_with_wrong_size(&self, computer: Id, bytes: &[u8]) {
        let request = self
            .archive_request(computer)
            .expect("the Space posted an archive request");
        let client = reqwest::Client::new();
        let mut put = client.put(&request.url).body(bytes.to_vec());
        for (name, value) in &request.headers {
            put = put.header(name, value);
        }
        let response = put.send().await.expect("the fake S3 accepts the upload");
        assert!(response.status().is_success());
        let sha256 = neha::blob::digest(bytes);
        let mut inner = self.state();
        inner.archives.insert(
            computer.to_string(),
            FakeTransfer {
                state: "complete",
                generation: u64::try_from(request.generation).unwrap(),
                sha256: Some(sha256),
                bytes: Some(bytes.len() as u64 + 99),
            },
        );
    }

    /// Runs the restore Job's download: GETs the presigned URL with the signed
    /// headers and records the restored bytes.
    pub(crate) async fn complete_restore(&self, computer: Id) {
        let request = self
            .restore_request(computer)
            .expect("the Space posted a restore request");
        let client = reqwest::Client::new();
        let mut get = client.get(&request.download_url);
        for (name, value) in &request.download_headers {
            get = get.header(name, value);
        }
        let response = get.send().await.expect("the fake S3 accepts the download");
        assert!(
            response.status().is_success(),
            "the presigned download answered {}",
            response.status()
        );
        let bytes = response.bytes().await.expect("download body").to_vec();
        assert_eq!(
            neha::blob::digest(&bytes),
            request.sha256,
            "the restored bytes match the recorded archive digest"
        );
        let mut inner = self.state();
        inner.restored_objects.insert(computer.to_string(), bytes);
        inner.restores.insert(
            computer.to_string(),
            FakeTransfer {
                state: "complete",
                generation: u64::try_from(request.generation).unwrap(),
                sha256: Some(request.sha256),
                bytes: None,
            },
        );
    }
}

fn record_call(supervisor: &FakeSupervisor, call: String) {
    supervisor.calls.lock().unwrap().push(call);
}

async fn fake_create(
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let computer = body["computer"].as_str().unwrap_or_default().to_owned();
    record_call(&supervisor, format!("create {computer}"));
    supervisor.state().pvc.insert(computer, true);
    Json(json!({"container": "fake-worker"}))
}

async fn fake_start(
    axum::extract::Path(computer): axum::extract::Path<String>,
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
) -> axum::http::StatusCode {
    record_call(&supervisor, format!("start {computer}"));
    supervisor.state().pods.insert(computer);
    axum::http::StatusCode::NO_CONTENT
}

async fn fake_stop(
    axum::extract::Path(computer): axum::extract::Path<String>,
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
) -> axum::http::StatusCode {
    record_call(&supervisor, format!("stop {computer}"));
    supervisor.state().pods.remove(&computer);
    axum::http::StatusCode::NO_CONTENT
}

async fn fake_delete(
    axum::extract::Path(computer): axum::extract::Path<String>,
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    record_call(&supervisor, format!("delete {computer}"));
    let mut inner = supervisor.state();
    if let Some(status) = inner.delete_failure {
        let status = axum::http::StatusCode::from_u16(status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        return (status, Json(json!({"error": "delete refused"}))).into_response();
    }
    let transfer_running = inner
        .archives
        .get(&computer)
        .is_some_and(|transfer| transfer.state == "running")
        || inner
            .restores
            .get(&computer)
            .is_some_and(|transfer| transfer.state == "running");
    if inner.delete_conflicts && transfer_running {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"error": "a transfer Job is still running for this Worker"})),
        )
            .into_response();
    }
    inner.pvc.remove(&computer);
    inner.pods.remove(&computer);
    inner.archives.remove(&computer);
    inner.restores.remove(&computer);
    axum::http::StatusCode::NO_CONTENT.into_response()
}

async fn fake_archive_get(
    axum::extract::Path(computer): axum::extract::Path<String>,
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    record_call(&supervisor, format!("archive_status {computer}"));
    let inner = supervisor.state();
    if !inner.archive_supported || !inner.pvc.get(&computer).copied().unwrap_or(false) {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"error": "the Worker does not exist"})),
        )
            .into_response();
    }
    let transfer = inner.archives.get(&computer).cloned().unwrap_or_default();
    let mut body = json!({"state": transfer.state, "generation": transfer.generation});
    if let Some(sha256) = transfer.sha256 {
        body["sha256"] = json!(sha256);
    }
    if let Some(bytes) = transfer.bytes {
        body["bytes"] = json!(bytes);
    }
    Json(body).into_response()
}

async fn fake_archive_post(
    axum::extract::Path(computer): axum::extract::Path<String>,
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    record_call(&supervisor, format!("archive {computer}"));
    let generation = body["generation"].as_u64().unwrap_or(0);
    let mut inner = supervisor.state();
    if inner.archive_post_unavailable_once {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "retry"})),
        )
            .into_response();
    }
    if !inner.archive_supported || !inner.pvc.get(&computer).copied().unwrap_or(false) {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"error": "the Worker does not exist"})),
        )
            .into_response();
    }
    let recorded = inner
        .archives
        .get(&computer)
        .map_or(0, |transfer| transfer.generation);
    if generation == 0 {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"error": "generation must be greater than zero"})),
        )
            .into_response();
    }
    if recorded > 0 && generation == recorded {
        return (
            axum::http::StatusCode::ACCEPTED,
            Json(json!({"generation": generation})),
        )
            .into_response();
    }
    if generation < recorded {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"error": "archive generation is older than the recorded generation"})),
        )
            .into_response();
    }
    if inner.pods.contains(&computer) {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"error": "the Worker Pod still occupies this Worker's Workspace"})),
        )
            .into_response();
    }
    let headers: std::collections::BTreeMap<String, String> =
        serde_json::from_value(body["headers"].clone()).unwrap_or_default();
    inner.archive_requests.push(FakeArchiveRequest {
        computer: computer.clone(),
        generation: i64::try_from(generation).unwrap(),
        workspace: body["workspace"].as_str().unwrap_or_default().to_owned(),
        url: body["url"].as_str().unwrap_or_default().to_owned(),
        headers,
    });
    inner.archives.insert(
        computer,
        FakeTransfer {
            state: "running",
            generation,
            sha256: None,
            bytes: None,
        },
    );
    (
        axum::http::StatusCode::ACCEPTED,
        Json(json!({"generation": generation})),
    )
        .into_response()
}

async fn fake_archive_delete(
    computer: String,
    supervisor: FakeSupervisor,
    query: &str,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    record_call(&supervisor, format!("archive_cancel {computer}"));
    let mut inner = supervisor.state();
    if !inner.archive_cancel_supported {
        return (
            axum::http::StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({"error": "no route"})),
        )
            .into_response();
    }
    if let Some(status) = inner.archive_cancel_failure {
        let status = axum::http::StatusCode::from_u16(status)
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        return (status, Json(json!({"error": "cancel failed"}))).into_response();
    }
    if !inner.pvc.get(&computer).copied().unwrap_or(false) {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"error": "the Worker does not exist"})),
        )
            .into_response();
    }
    let generation = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("generation="))
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let transfer = inner.archives.get(&computer).cloned().unwrap_or_default();
    if generation == 0 || transfer.generation != generation {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"error": "the archive generation changed"})),
        )
            .into_response();
    }
    if transfer.state == "complete" {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"error": "the archive Job completed"})),
        )
            .into_response();
    }
    // Confirm the cancellation by dropping the active upload intent while
    // keeping the PVC and the generation high-water mark.
    inner.archives.insert(
        computer,
        FakeTransfer {
            state: "none",
            generation,
            sha256: None,
            bytes: None,
        },
    );
    axum::http::StatusCode::NO_CONTENT.into_response()
}

async fn fake_restore_get(
    axum::extract::Path(computer): axum::extract::Path<String>,
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    record_call(&supervisor, format!("restore_status {computer}"));
    let inner = supervisor.state();
    if !inner.restore_supported || !inner.pvc.get(&computer).copied().unwrap_or(false) {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"error": "the Worker does not exist"})),
        )
            .into_response();
    }
    let transfer = inner.restores.get(&computer).cloned().unwrap_or_default();
    Json(json!({"state": transfer.state, "generation": transfer.generation})).into_response()
}

async fn fake_restore_post(
    axum::extract::Path(computer): axum::extract::Path<String>,
    axum::extract::State(supervisor): axum::extract::State<FakeSupervisor>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    record_call(&supervisor, format!("restore {computer}"));
    let generation = body["generation"].as_u64().unwrap_or(0);
    let mut inner = supervisor.state();
    if !inner.restore_supported {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(json!({"error": "no route"})),
        )
            .into_response();
    }
    let recorded = inner
        .restores
        .get(&computer)
        .map_or(0, |transfer| transfer.generation);
    if inner.pvc.get(&computer).copied().unwrap_or(false) {
        if recorded > 0 && recorded == generation {
            return (
                axum::http::StatusCode::ACCEPTED,
                Json(json!({"generation": generation})),
            )
                .into_response();
        }
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"error": "a Worker PVC already exists for this Computer"})),
        )
            .into_response();
    }
    if inner.pods.contains(&computer) {
        return (
            axum::http::StatusCode::CONFLICT,
            Json(json!({"error": "a Worker Pod still occupies this Worker's Workspace"})),
        )
            .into_response();
    }
    let download_headers: std::collections::BTreeMap<String, String> =
        serde_json::from_value(body["download_headers"].clone()).unwrap_or_default();
    inner.restore_requests.push(FakeRestoreRequest {
        computer: computer.clone(),
        generation: i64::try_from(generation).unwrap(),
        workspace: body["workspace"].as_str().unwrap_or_default().to_owned(),
        token: body["token"].as_str().unwrap_or_default().to_owned(),
        download_url: body["download_url"].as_str().unwrap_or_default().to_owned(),
        download_headers,
        sha256: body["sha256"].as_str().unwrap_or_default().to_owned(),
    });
    inner.pvc.insert(computer.clone(), true);
    inner.restores.insert(
        computer,
        FakeTransfer {
            state: "running",
            generation,
            sha256: None,
            bytes: None,
        },
    );
    (
        axum::http::StatusCode::ACCEPTED,
        Json(json!({"generation": generation})),
    )
        .into_response()
}

async fn fake_reset_get() -> Json<Value> {
    Json(json!({"state": "none", "generation": 0}))
}

async fn fake_reset_post() -> axum::http::StatusCode {
    axum::http::StatusCode::NO_CONTENT
}

/// Starts a scriptable fake Supervisor and returns its handle and URL.
pub(crate) async fn fake_supervisor() -> (FakeSupervisor, tokio::task::JoinHandle<()>) {
    use axum::response::IntoResponse as _;

    let calls = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::new(Mutex::new(FakeSupervisorState {
        archive_supported: true,
        restore_supported: true,
        ..FakeSupervisorState::default()
    }));
    let supervisor = FakeSupervisor {
        url: String::new(),
        calls,
        state,
    };
    let s_create = supervisor.clone();
    let s_action = supervisor.clone();
    let s_delete = supervisor.clone();
    let s_archive_get = supervisor.clone();
    let s_archive_post = supervisor.clone();
    let s_archive_delete = supervisor.clone();
    let s_restore_get = supervisor.clone();
    let s_restore_post = supervisor.clone();
    let fake = neha_supervisor_client::test_support::FakeSupervisor::builder()
        .on_create(move |call| {
            let sup = s_create.clone();
            async move {
                fake_create(axum::extract::State(sup), Json(call.body))
                    .await
                    .into_response()
            }
        })
        .on_action(move |call| {
            let sup = s_action.clone();
            async move {
                match call.action.as_str() {
                    "start" => fake_start(
                        axum::extract::Path(call.computer),
                        axum::extract::State(sup),
                    )
                    .await
                    .into_response(),
                    "stop" => fake_stop(
                        axum::extract::Path(call.computer),
                        axum::extract::State(sup),
                    )
                    .await
                    .into_response(),
                    _ => axum::http::StatusCode::NO_CONTENT.into_response(),
                }
            }
        })
        .on_delete_worker(move |call| {
            let sup = s_delete.clone();
            async move {
                fake_delete(
                    axum::extract::Path(call.computer),
                    axum::extract::State(sup),
                )
                .await
            }
        })
        .on_archive_get(move |call| {
            let sup = s_archive_get.clone();
            async move {
                fake_archive_get(
                    axum::extract::Path(call.computer),
                    axum::extract::State(sup),
                )
                .await
            }
        })
        .on_archive_post(move |call| {
            let sup = s_archive_post.clone();
            async move {
                fake_archive_post(
                    axum::extract::Path(call.computer),
                    axum::extract::State(sup),
                    Json(call.body),
                )
                .await
            }
        })
        .on_archive_delete(move |call| {
            let sup = s_archive_delete.clone();
            async move { fake_archive_delete(call.computer, sup, &call.query).await }
        })
        .on_restore_get(move |call| {
            let sup = s_restore_get.clone();
            async move {
                fake_restore_get(
                    axum::extract::Path(call.computer),
                    axum::extract::State(sup),
                )
                .await
            }
        })
        .on_restore_post(move |call| {
            let sup = s_restore_post.clone();
            async move {
                fake_restore_post(
                    axum::extract::Path(call.computer),
                    axum::extract::State(sup),
                    Json(call.body),
                )
                .await
            }
        })
        .on_reset_get(|_| async { fake_reset_get().await.into_response() })
        .on_reset_post(|_| async { fake_reset_post().await.into_response() })
        .start()
        .await;
    let supervisor = FakeSupervisor {
        url: fake.url().to_owned(),
        ..supervisor
    };
    (supervisor, fake.into_task())
}

/// Opens a Space whose File store is the fake S3 and whose Worker is managed
/// through the fake Supervisor.
pub(crate) async fn archive_space(
    supervisor: &FakeSupervisor,
    s3_endpoint: &str,
    timings: crate::workers::WorkspaceArchiveTimings,
) -> (
    tempfile::TempDir,
    Arc<crate::server::SpaceServer>,
    Arc<WorkerRuntime>,
    WorkerConfig,
    Id,
) {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    neha_blob::blobs::set_test_s3_credentials_for_endpoint(s3_endpoint, "neha-test", "neha-test");
    let storage = crate::config::S3Storage {
        bucket: "neha".to_owned(),
        region: "us-east-1".to_owned(),
        prefix: "test".to_owned(),
        endpoint: s3_endpoint.to_owned(),
        profile: None,
        virtual_host: false,
        sse_kms_key_id: Some("alias/neha-test".to_owned()),
    };
    let server = Arc::new(
        crate::server::SpaceServer::open_with_storage_for_test(
            home,
            crate::config::Storage::S3(storage),
            crate::config::WorkerPlan::LocalOnly,
        )
        .await
        .unwrap(),
    );
    server.store.set_workspace_archive_idle_days(7);
    server.store.set_workspace_archive_enabled(true);
    let config = WorkerConfig::for_test(
        supervisor.url.clone(),
        "secret",
        false,
        Duration::from_secs(3600),
    )
    .with_workspace_archive_timings(timings);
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

/// The production archive timings with polling disabled for deterministic
/// single-tick tests.
pub(crate) fn test_archive_timings() -> crate::workers::WorkspaceArchiveTimings {
    let mut timings = crate::workers::WorkspaceArchiveTimings::production();
    timings.poll = Duration::ZERO;
    timings
}
