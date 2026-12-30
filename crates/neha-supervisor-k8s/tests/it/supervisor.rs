//! HTTP contract tests against the in-memory Kubernetes API.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt as _;
use k8s_openapi::ByteString;
use neha_supervisor_k8s::http::TaskRegistry;
use neha_supervisor_k8s::supervisor::REQUEST_BUDGET;
use neha_supervisor_k8s::{AppState, Config, Supervisor, WorkerInjectMode, router};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt as _;

use crate::mock::MockK8s;

const SPACE: &str = "01a22190-0000-7000-8000-000000000000";
const COMPUTER: &str = "01a22191-0000-7000-8000-000000000000";
const COMPUTER_2: &str = "01a22192-0000-7000-8000-000000000000";
const COMPUTER_3: &str = "01a22194-0000-7000-8000-000000000000";
const COMPUTER_4: &str = "01a22195-0000-7000-8000-000000000000";
const SPACE_2: &str = "01a22193-0000-7000-8000-000000000000";
const TOKEN: &str = "supervisor-secret";

#[derive(Clone)]
struct TestApp {
    app: Router,
    mock: MockK8s,
    config: Config,
    budget: Duration,
    capacity: usize,
    registry: Arc<TaskRegistry>,
    supervisor: Arc<Supervisor>,
    clock: Option<Arc<AtomicI64>>,
}

impl TestApp {
    fn base_config() -> Config {
        Config::new("neha-workers", TOKEN)
            .with_worker_image("worker:test")
            .with_runtime_class("kata")
            .with_space_url("http://neha-gateway.neha-system.svc.cluster.local")
            .with_public_host("neha.test")
            // Most fixtures override the Worker image with `worker:*` tags to
            // prove adoption and restore behavior; the allowlist-focused tests
            // build their own Config with the production defaults.
            .with_worker_image_allowlist("worker:".parse().expect("a valid test allowlist"))
    }

    fn new() -> Self {
        Self::with_public_host("neha.test")
    }

    fn with_public_host(public_host: &str) -> Self {
        Self::with_budget(public_host, REQUEST_BUDGET)
    }

    fn with_budget(public_host: &str, budget: Duration) -> Self {
        Self::with_limits(public_host, budget, 64)
    }

    fn with_limits(public_host: &str, budget: Duration, capacity: usize) -> Self {
        let config = Self::base_config().with_public_host(public_host);
        Self::from_config(config, budget, capacity)
    }

    fn with_capacity_limits(max_active: usize, max_queue: Option<usize>) -> Self {
        let mut config = Self::base_config().with_max_active(max_active);
        if let Some(max_queue) = max_queue {
            config = config.with_max_queue(max_queue);
        }
        Self::from_config(config, REQUEST_BUDGET, 64)
    }

    fn with_intent_window_seconds(seconds: u64) -> Self {
        let config = Self::base_config().with_intent_window_seconds(seconds);
        Self::from_config(config, REQUEST_BUDGET, 64)
    }

    fn with_storage_size(storage_size: &str) -> Self {
        let config = Self::base_config().with_worker_storage_size(storage_size);
        Self::from_config(config, REQUEST_BUDGET, 64)
    }

    fn with_storage(size: &str, storage_class: &str) -> Self {
        let config = Self::base_config()
            .with_worker_storage_size(size)
            .with_worker_storage_class(storage_class);
        Self::from_config(config, REQUEST_BUDGET, 64)
    }

    fn with_orphan_disconnect_seconds(seconds: u64) -> Self {
        let config = Self::base_config().with_worker_orphan_disconnect_seconds(seconds);
        Self::from_config(config, REQUEST_BUDGET, 64)
    }

    fn with_egress_proxy(proxy: &str, no_proxy: &[&str]) -> Self {
        let config = Self::base_config()
            .with_worker_egress_proxy(proxy)
            .with_worker_no_proxy(no_proxy.iter().copied());
        Self::from_config(config, REQUEST_BUDGET, 64)
    }

    fn from_config(config: Config, budget: Duration, capacity: usize) -> Self {
        Self::from_config_and_clock(config, budget, capacity, None)
    }

    fn with_clock(now: Arc<AtomicI64>) -> Self {
        let config = Self::base_config();
        Self::from_config_and_clock(config, REQUEST_BUDGET, 64, Some(now))
    }

    fn with_clock_and_preparation(now: Arc<AtomicI64>, preparation: Duration) -> Self {
        let config = Self::base_config().with_intent_preparation_budget(preparation);
        Self::from_config_and_clock(config, REQUEST_BUDGET, 64, Some(now))
    }

    fn with_worker_injection(mode: WorkerInjectMode, worker_bin_image: &str) -> Self {
        let config = Self::base_config().with_worker_injection(mode, worker_bin_image);
        Self::from_config(config, REQUEST_BUDGET, 64)
    }

    fn from_config_and_clock(
        config: Config,
        budget: Duration,
        capacity: usize,
        clock: Option<Arc<AtomicI64>>,
    ) -> Self {
        let mock = MockK8s::new();
        let supervisor = Arc::new(match &clock {
            Some(clock) => {
                let clock = Arc::clone(clock);
                Supervisor::with_unix_clock(
                    mock.client(),
                    config.clone(),
                    Arc::new(move || clock.load(Ordering::SeqCst)),
                )
            }
            None => Supervisor::new(mock.client(), config.clone()),
        });
        let registry = Arc::new(TaskRegistry::default());
        let app = router(Arc::new(AppState::with_limits_and_registry(
            Arc::clone(&supervisor),
            TOKEN,
            budget,
            capacity,
            Arc::clone(&registry),
        )));
        Self {
            app,
            mock,
            config,
            budget,
            capacity,
            registry,
            supervisor,
            clock,
        }
    }

    fn restarted(&self) -> Self {
        self.restarted_with_config(self.config.clone())
    }

    fn restarted_with_config(&self, config: Config) -> Self {
        let supervisor = Arc::new(match &self.clock {
            Some(clock) => {
                let clock = Arc::clone(clock);
                Supervisor::with_unix_clock(
                    self.mock.client(),
                    config.clone(),
                    Arc::new(move || clock.load(Ordering::SeqCst)),
                )
            }
            None => Supervisor::new(self.mock.client(), config.clone()),
        });
        let registry = Arc::new(TaskRegistry::default());
        let app = router(Arc::new(AppState::with_limits_and_registry(
            Arc::clone(&supervisor),
            TOKEN,
            self.budget,
            self.capacity,
            Arc::clone(&registry),
        )));
        Self {
            app,
            mock: self.mock.clone(),
            config,
            budget: self.budget,
            capacity: self.capacity,
            registry,
            supervisor,
            clock: self.clock.clone(),
        }
    }

    fn hard_exit(&self) {
        self.registry.abort_all();
    }

    async fn reconcile(&self) {
        self.supervisor.reconcile_namespace().await.unwrap();
    }

    async fn call(
        &self,
        method: &str,
        uri: &str,
        body: Option<Value>,
        epoch: Option<u64>,
        authorized: bool,
    ) -> (StatusCode, Value) {
        let (status, _, value) = self
            .call_with_headers(method, uri, body, epoch, authorized)
            .await;
        (status, value)
    }

    async fn create_worker(&self, computer: &str, image: Option<&str>, epoch: u64) -> StatusCode {
        self.call(
            "POST",
            "/v1/workers",
            Some(worker_body(computer, image)),
            Some(epoch),
            true,
        )
        .await
        .0
    }

    async fn worker_action(
        &self,
        computer: &str,
        action: &str,
        body: Option<Value>,
        epoch: u64,
    ) -> StatusCode {
        self.call(
            "POST",
            &worker_uri(computer, action),
            body,
            Some(epoch),
            true,
        )
        .await
        .0
    }

    async fn call_with_headers(
        &self,
        method: &str,
        uri: &str,
        body: Option<Value>,
        epoch: Option<u64>,
        authorized: bool,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if authorized {
            builder = builder.header("authorization", format!("Bearer {TOKEN}"));
        }
        if let Some(epoch) = epoch {
            builder = builder.header("x-neha-epoch", epoch.to_string());
        }
        let body = match body {
            Some(body) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&body).expect("request JSON"))
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(builder.body(body).expect("request"))
            .await
            .expect("Supervisor response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("response body")
            .to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("response JSON")
        };
        if status == StatusCode::BAD_GATEWAY {
            eprintln!("Supervisor backend error: {value}");
        }
        (status, headers, value)
    }
}

fn worker_body(computer: &str, image: Option<&str>) -> Value {
    let mut body = json!({
        "computer": computer,
        "workspace": format!("spaces/{SPACE}/workspaces/{computer}"),
        "space_id": SPACE,
        "public_host": "work.neha.test",
        "token": "worker-token",
        "future_field": true,
    });
    if let Some(image) = image {
        body["image"] = json!(image);
    }
    body
}

fn worker_uri(computer: &str, action: &str) -> String {
    format!("/v1/workers/{computer}/{action}?space_id={SPACE}")
}

fn pod_name(computer: &str) -> String {
    format!("neha-worker-{computer}")
}

fn pvc_name(computer: &str) -> String {
    format!("neha-ws-{computer}")
}

fn config_map_name() -> String {
    format!("neha-space-epoch-{SPACE}")
}

fn labels(computer: &str) -> Value {
    json!({ "neha.worker": "1", "neha.computer": computer, "neha.space_id": SPACE })
}

fn labels_in(space: &str, computer: &str) -> Value {
    json!({ "neha.worker": "1", "neha.computer": computer, "neha.space_id": space })
}

fn computer_id(index: u32) -> String {
    format!("01a22190-0000-7000-8000-{index:012x}")
}

fn space_id(index: u32) -> String {
    format!("01a22200-0000-7000-8000-{index:012x}")
}

fn worker_body_in(space: &str, computer: &str) -> Value {
    json!({
        "computer": computer,
        "workspace": format!("spaces/{space}/workspaces/{computer}"),
        "space_id": space,
        "public_host": "work.neha.test",
        "token": "worker-token",
    })
}

fn assert_no_full_namespace_lists(app: &TestApp) {
    let offending: Vec<_> = app
        .mock
        .requests()
        .into_iter()
        .filter(|request| {
            if request.method != "GET" {
                return false;
            }
            if !request.path.ends_with("/pods") && !request.path.ends_with("/jobs") {
                return false;
            }
            let query = request.query.as_deref().unwrap_or_default();
            !query.contains("watch=true") && !query.contains("labelSelector=")
        })
        .collect();
    assert!(
        offending.is_empty(),
        "a whole-namespace list was issued: {offending:?}"
    );
}

fn set_pvc_intent(mock: &MockK8s, computer: &str, annotation: &str, value: &str) {
    mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(computer),
        annotation,
        value,
    );
    let mut labels = labels(computer);
    labels["neha.has-intent"] = json!("1");
    mock.update_labels("persistentvolumeclaims", &pvc_name(computer), labels);
}

fn seed_unlabeled_pod(mock: &MockK8s, computer: &str) {
    mock.seed(
        "pods",
        json!({
            "metadata": { "name": "unlabeled-occupant" },
            "spec": {
                "containers": [{ "name": "occupant", "image": "other:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(computer) },
                }],
            },
            "status": { "phase": "Running" },
        }),
    );
}

fn seed_pvc(mock: &MockK8s, computer: &str, space: &str) {
    mock.seed(
        "persistentvolumeclaims",
        json!({
            "metadata": { "name": pvc_name(computer), "labels": labels_in(space, computer) },
            "spec": {
                "accessModes": ["ReadWriteOnce"],
                "resources": { "requests": { "storage": "1Gi" } },
            },
        }),
    );
}

fn set_restore_intent(mock: &MockK8s, computer: &str, value: &str) {
    mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(computer),
        "neha.restore-intent",
        value,
    );
    let mut pvc_labels = mock
        .get("persistentvolumeclaims", &pvc_name(computer))
        .expect("the Worker PVC")["metadata"]["labels"]
        .as_object()
        .expect("PVC labels")
        .clone();
    pvc_labels.insert("neha.has-intent".to_owned(), json!("1"));
    mock.update_labels(
        "persistentvolumeclaims",
        &pvc_name(computer),
        Value::Object(pvc_labels),
    );
}

/// Rewrites one Worker PVC without the named annotation, simulating a PVC
/// created by a Supervisor that predates that annotation.
fn remove_pvc_annotation(mock: &MockK8s, computer: &str, key: &str) {
    let mut pvc = mock
        .get("persistentvolumeclaims", &pvc_name(computer))
        .expect("the Worker PVC");
    pvc["metadata"]["annotations"]
        .as_object_mut()
        .expect("PVC annotations")
        .remove(key);
    mock.seed("persistentvolumeclaims", pvc);
}

/// Seeds a pre-upgrade restored PVC: it records the restore generation but has
/// no `neha.restore-state` annotation, only an interrupted restore intent.
fn seed_legacy_restore_intent(mock: &MockK8s, computer: &str, timestamp: &str) {
    mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(computer),
        "neha.restore-generation",
        "1",
    );
    mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(computer),
        "neha.image",
        "worker:restore",
    );
    set_restore_intent(mock, computer, timestamp);
}

async fn create_worker(app: &TestApp) {
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
}

async fn legacy_worker_app(clock: &Arc<AtomicI64>, intent: &str) -> TestApp {
    let app = TestApp::with_clock(Arc::clone(clock));
    create_worker(&app).await;
    seed_legacy_restore_intent(&app.mock, COMPUTER, intent);
    app
}

async fn restore_app_with_legacy_intent(
    clock: &Arc<AtomicI64>,
    job_status: Option<Value>,
    intent: &str,
) -> (TestApp, String) {
    let app = TestApp::with_clock(Arc::clone(clock));
    let (status, body) = app
        .call(
            "POST",
            &worker_uri(COMPUTER, "restore"),
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    let job_name = transfer_job_name("restore", COMPUTER, 1);
    if let Some(status) = job_status {
        app.mock.update_status("jobs", &job_name, status);
    }
    remove_pvc_annotation(&app.mock, COMPUTER, "neha.restore-state");
    set_restore_intent(&app.mock, COMPUTER, intent);
    (app, job_name)
}

fn pvc_annotations(app: &TestApp) -> Value {
    app.mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .expect("the Worker PVC")["metadata"]["annotations"]
        .clone()
}

async fn assert_start_and_reset_blocked(app: &TestApp, start_epoch: u64, reset_epoch: u64) {
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            None,
            Some(start_epoch),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "reset"),
            None,
            Some(reset_epoch),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
}

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

async fn wait_for_supervisor(
    app: &TestApp,
    what: &str,
    mut ready: impl FnMut(&Supervisor) -> bool,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if ready(&app.supervisor) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn seed_worker_pod(
    mock: &MockK8s,
    computer: &str,
    name: &str,
    labels: Value,
    status: Option<Value>,
    terminating: bool,
) {
    let mut metadata = json!({ "name": name, "labels": labels });
    if terminating {
        metadata["deletionTimestamp"] = json!("2026-12-05T00:00:00Z");
    }
    let mut pod = json!({
        "metadata": metadata,
        "spec": {
            "containers": [{ "name": "worker", "image": "worker:test" }],
            "restartPolicy": "Never",
            "volumes": [{
                "name": "workspace",
                "persistentVolumeClaim": { "claimName": pvc_name(computer) },
            }],
        },
    });
    if let Some(status) = status {
        pod["status"] = status;
    }
    mock.seed("pods", pod);
}

fn reflector_requests(app: &TestApp, resource: &str) -> (usize, usize) {
    let suffix = format!("/{resource}");
    let mut lists = 0;
    let mut watches = 0;
    for request in app.mock.requests() {
        if request.method != "GET" || !request.path.ends_with(&suffix) {
            continue;
        }
        let query = request.query.as_deref().unwrap_or_default();
        if query.contains("watch=true") {
            watches += 1;
        } else if !query.contains("labelSelector=") {
            lists += 1;
        }
    }
    (lists, watches)
}

fn seed_terminating_pod(mock: &MockK8s, computer: &str) {
    mock.seed(
        "pods",
        json!({
            "metadata": {
                "name": pod_name(computer),
                "labels": labels(computer),
                "deletionTimestamp": "2026-12-05T00:00:00Z",
            },
            "spec": {
                "containers": [{ "name": "worker", "image": "worker:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(computer) },
                }],
            },
            "status": { "phase": "Running" },
        }),
    );
}

fn seed_job(mock: &MockK8s, computer: &str, name: &str, status: Value) {
    mock.seed(
        "jobs",
        json!({
            "metadata": { "name": name, "labels": labels(computer) },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "cleanup", "image": "worker:test" }],
                        "restartPolicy": "Never",
                        "volumes": [{
                            "name": "workspace",
                            "persistentVolumeClaim": { "claimName": pvc_name(computer) },
                        }],
                    },
                },
            },
            "status": status,
        }),
    );
}

fn seed_reset_child(
    mock: &MockK8s,
    computer: &str,
    job: &Value,
    name: &str,
    phase: &str,
    terminating: bool,
) {
    let mut metadata = json!({
        "name": name,
        "labels": labels(computer),
        "ownerReferences": [{
            "apiVersion": "batch/v1",
            "kind": "Job",
            "name": job["metadata"]["name"],
            "uid": job["metadata"]["uid"],
            "controller": true,
        }],
    });
    if terminating {
        metadata["deletionTimestamp"] = json!("2026-12-05T00:00:00Z");
    }
    mock.seed(
        "pods",
        json!({
            "metadata": metadata,
            "spec": {
                "containers": [{ "name": "cleanup", "image": "worker:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(computer) },
                }],
            },
            "status": { "phase": phase },
        }),
    );
}

const TRANSFER_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn archive_body_in(space: &str, computer: &str, generation: u64) -> Value {
    json!({
        "space_id": space,
        "workspace": format!("spaces/{space}/workspaces/{computer}"),
        "public_host": "work.neha.test",
        "generation": generation,
        "url": format!(
            "https://s3.neha.test/neha/spaces/{space}/workspaces/{computer}/gen-{generation}.tar.gz?X-Amz-Signature=abc"
        ),
        "headers": {
            "x-amz-server-side-encryption": "aws:kms",
            "content-type": "application/gzip",
        },
    })
}

fn archive_body(computer: &str, generation: u64) -> Value {
    archive_body_in(SPACE, computer, generation)
}

fn restore_body_in(space: &str, computer: &str, generation: u64, token: &str) -> Value {
    json!({
        "space_id": space,
        "workspace": format!("spaces/{space}/workspaces/{computer}"),
        "public_host": "work.neha.test",
        "token": token,
        "image": "worker:restore",
        "generation": generation,
        "download_url": format!(
            "https://s3.neha.test/neha/spaces/{space}/workspaces/{computer}/gen-{generation}.tar.gz?X-Amz-Signature=def"
        ),
        "download_headers": {
            "x-amz-server-side-encryption": "aws:kms",
        },
        "sha256": TRANSFER_SHA,
        "future_field": true,
    })
}

fn restore_body(computer: &str, generation: u64) -> Value {
    restore_body_in(SPACE, computer, generation, "restored-token")
}

fn transfer_job_name(kind: &str, computer: &str, generation: u64) -> String {
    format!("neha-{kind}-{computer}-g{generation}")
}

fn transfer_secret_name(computer: &str, generation: u64) -> String {
    format!("neha-xfer-tok-{computer}-g{generation}")
}

fn seed_transfer_child(
    mock: &MockK8s,
    computer: &str,
    job: &Value,
    name: &str,
    phase: &str,
    exit_code: i32,
    message: Option<&str>,
) {
    let job_name = job["metadata"]["name"].as_str().expect("job name");
    let mut terminated = json!({ "exitCode": exit_code });
    if let Some(message) = message {
        terminated["message"] = json!(message);
    }
    mock.seed(
        "pods",
        json!({
            "metadata": {
                "name": name,
                "labels": job["metadata"]["labels"].clone(),
                "ownerReferences": [{
                    "apiVersion": "batch/v1",
                    "kind": "Job",
                    "name": job_name,
                    "uid": job["metadata"]["uid"],
                    "controller": true,
                }],
            },
            "spec": {
                "containers": [{ "name": "transfer", "image": "worker:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(computer) },
                }],
            },
            "status": {
                "phase": phase,
                "containerStatuses": [{
                    "name": "transfer",
                    "image": "worker:test",
                    "imageId": "worker:test",
                    "ready": true,
                    "restartCount": 0,
                    "state": { "terminated": terminated },
                }],
            },
        }),
    );
}

fn secret_bytes(secret: &Value, key: &str) -> Vec<u8> {
    let bytes: ByteString =
        serde_json::from_value(secret["data"][key].clone()).expect("a base64 Secret data value");
    bytes.0
}

async fn await_reached(reached: &Arc<Notify>) {
    tokio::time::timeout(Duration::from_secs(1), reached.notified())
        .await
        .expect("the mock barrier was reached");
}

async fn await_reflector_watches(app: &TestApp) {
    for _ in 0..200 {
        let requests = app.mock.requests();
        let watched = |resource: &str| {
            requests.iter().any(|request| {
                request.method == "GET"
                    && request.path.ends_with(&format!("/{resource}"))
                    && request
                        .query
                        .as_deref()
                        .is_some_and(|query| query.contains("watch=true"))
            })
        };
        if watched("pods") && watched("jobs") {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the reflectors did not open their watches");
}

async fn assert_pending<T>(task: &tokio::task::JoinHandle<T>) {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(
        !task.is_finished(),
        "the per-Space lock did not serialize the call"
    );
}

fn spawn_call(
    app: Arc<TestApp>,
    method: &'static str,
    uri: String,
    body: Option<Value>,
    epoch: Option<u64>,
) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    tokio::spawn(async move { app.call(method, &uri, body, epoch, true).await })
}

#[tokio::test]
async fn health_is_public_and_mutations_require_auth_and_epoch() {
    let app = TestApp::new();
    let (status, body) = app.call("GET", "/healthz", None, None, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "ok": true }));

    let (status, _) = app
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            false,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = app
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            None,
            true,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = app
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);

    let mut invalid = worker_body("not-a-uuid", None);
    invalid["computer"] = json!("not-a-uuid");
    let (status, _) = app
        .call("POST", "/v1/workers", Some(invalid), Some(2), true)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = app
        .call("POST", "/v1/workers", Some(json!([])), Some(2), true)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn create_materializes_rwo_storage_and_token_without_starting_a_pod() {
    let app = TestApp::new();
    let (status, body) = app
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, Some("worker:v11"))),
            Some(7),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["container"], json!(pod_name(COMPUTER)));

    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(pvc["spec"]["accessModes"], json!(["ReadWriteOnce"]));
    assert_eq!(pvc["metadata"]["labels"]["neha.space_id"], json!(SPACE));
    assert_eq!(pvc["metadata"]["annotations"]["neha.epoch"], json!("7"));
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.image"],
        json!("worker:v11")
    );
    assert!(app.mock.list("pods").is_empty());

    let secret = app
        .mock
        .get("secrets", "neha-tok-01a22191-0000-7000-8000-000000000000")
        .unwrap();
    let token: ByteString = serde_json::from_value(secret["data"]["token"].clone()).unwrap();
    assert_eq!(token.0, b"worker-token");
    let config_map = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(config_map["data"]["neha.epoch"], json!("7"));
    let requests = app.mock.requests();
    for resource in ["configmaps", "persistentvolumeclaims", "secrets"] {
        assert!(
            requests.iter().any(|request| request.method == "POST"
                && request.path.contains(&format!("/{resource}"))),
            "the absent {resource} must be created with POST"
        );
        assert!(
            !requests.iter().any(|request| request.method == "PATCH"
                && request.path.contains(&format!("/{resource}/"))),
            "the absent {resource} must not be patched into existence"
        );
    }
}

#[tokio::test]
async fn every_mutation_rejects_an_epoch_older_than_durable_state() {
    let app = TestApp::new();
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(10),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    for action in ["start", "stop", "reset"] {
        let (status, _) = app
            .call("POST", &worker_uri(COMPUTER, action), None, Some(9), true)
            .await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "{action} accepted an old epoch"
        );
    }
    let (status, _) = app
        .call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(9),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = app
        .call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(9),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(app.mock.list("pods").is_empty());
}

#[tokio::test]
async fn a_resource_version_conflict_rereads_and_retries() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let before = app.mock.requests().len();
    app.mock.conflict_next_patch("configmaps");
    let (status, _) = app
        .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let patches = app.mock.requests()[before..]
        .iter()
        .filter(|request| request.method == "PATCH" && request.path.contains("/configmaps/"))
        .count();
    assert!(patches >= 2, "the conflicting epoch update was not retried");
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.epoch"],
        json!("2")
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.epoch"],
        json!("2")
    );
    assert_eq!(app.mock.list("pods").len(), 1);
}

#[tokio::test]
async fn a_conflict_that_advanced_the_epoch_never_regresses_it() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.conflict_next_patch_with_epoch("configmaps", 3);
    let (status, _) = app
        .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.epoch"],
        json!("3")
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.epoch"],
        json!("1")
    );
    assert!(app.mock.list("pods").is_empty());
}

#[tokio::test]
async fn start_builds_a_fenced_pod_adopts_its_image_and_recreates_a_terminal_pod() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_eq!(pod["spec"]["runtimeClassName"], json!("kata"));
    assert_eq!(pod["spec"]["restartPolicy"], json!("Never"));
    assert_eq!(pod["spec"]["automountServiceAccountToken"], json!(false));
    assert_eq!(pod["spec"]["securityContext"]["runAsNonRoot"], json!(true));
    assert_eq!(pod["spec"]["securityContext"]["runAsUser"], json!(10001));
    let container = &pod["spec"]["containers"][0];
    assert_eq!(container["image"], json!("worker:test"));
    assert!(pod["spec"].get("initContainers").is_none());
    assert!(container.get("command").is_none());
    assert!(container.get("args").is_none());
    assert_eq!(container["workingDir"], json!("/workspace"));
    assert_eq!(
        container["securityContext"]["readOnlyRootFilesystem"],
        json!(true)
    );
    assert_eq!(
        container["securityContext"]["allowPrivilegeEscalation"],
        json!(false)
    );
    assert_eq!(container["securityContext"]["runAsUser"], json!(10001));
    assert_eq!(
        container["securityContext"]["capabilities"]["drop"],
        json!(["ALL"])
    );
    assert_eq!(
        pod["spec"]["volumes"][0]["persistentVolumeClaim"]["claimName"],
        json!(pvc_name(COMPUTER))
    );
    assert_eq!(
        pod["spec"]["volumes"][1]["emptyDir"]["medium"],
        json!("Memory")
    );
    assert_eq!(
        pod["spec"]["volumes"][2]["emptyDir"]["medium"],
        json!("Memory")
    );
    assert_eq!(
        pod["spec"]["volumes"][2]["emptyDir"]["sizeLimit"],
        json!("256Mi")
    );
    let mounts = container["volumeMounts"].as_array().unwrap();
    assert!(
        mounts
            .iter()
            .any(|mount| mount["name"] == "shm" && mount["mountPath"] == "/dev/shm"),
        "the Worker Pod mounts a writable /dev/shm"
    );
    let env = container["env"].as_array().unwrap();
    assert!(
        env.iter()
            .any(|entry| entry["name"] == "NEHA_WORKER_SPACE_URL"
                && entry["value"] == "http://neha-gateway.neha-system.svc.cluster.local")
    );
    assert!(env.iter().any(|entry| entry["name"] == "NEHA_SPACE_URL"
        && entry["value"] == "http://neha-gateway.neha-system.svc.cluster.local"));
    assert!(
        env.iter()
            .any(|entry| entry["name"] == "NEHA_WORKER_HOST" && entry["value"] == "work.neha.test")
    );
    assert!(env.iter().any(|entry| entry["name"] == "NEHA_WORKER_TOKEN"
        && entry["valueFrom"]["secretKeyRef"]["name"] == format!("neha-tok-{COMPUTER}")));

    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod_creates = || {
        app.mock
            .requests()
            .iter()
            .filter(|request| request.method == "POST" && request.path.ends_with("/pods"))
            .count()
    };
    assert_eq!(pod_creates(), 1, "a matching Pod must be adopted");

    // The Worker now runs its previous image; a release must keep it alive.
    app.mock
        .update_status("pods", &pod_name(COMPUTER), json!({ "phase": "Running" }));

    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, Some("worker:v12"))),
        Some(4),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(5), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        pod_creates(),
        1,
        "a running Pod from a previous image must be adopted, not recreated"
    );
    assert_eq!(
        app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["spec"]["containers"][0]["image"],
        json!("worker:test")
    );

    // A Worker that naturally stopped is cold: the next start uses the new image.
    app.mock
        .update_status("pods", &pod_name(COMPUTER), json!({ "phase": "Succeeded" }));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(6), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        pod_creates(),
        2,
        "a terminal Pod must be recreated with the new image"
    );
    assert_eq!(
        app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["spec"]["containers"][0]["image"],
        json!("worker:v12")
    );
}

#[tokio::test]
async fn worker_injection_installs_the_binary_for_both_modes() {
    for (mode, expects_image_volume) in [
        (WorkerInjectMode::InitContainer, false),
        (WorkerInjectMode::ImageVolume, true),
    ] {
        let app = TestApp::with_worker_injection(mode, "neha-worker-bin:test");
        assert_eq!(
            app.create_worker(COMPUTER, None, 1).await,
            StatusCode::CREATED,
            "{mode:?}"
        );
        assert_eq!(
            app.worker_action(COMPUTER, "start", None, 2).await,
            StatusCode::NO_CONTENT,
            "{mode:?}"
        );
        let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
        let installer = &pod["spec"]["initContainers"][0];
        assert_eq!(
            installer["image"],
            json!("neha-worker-bin:test"),
            "{mode:?}"
        );
        assert_eq!(
            installer["command"],
            json!(["/bin/neha-worker"]),
            "{mode:?}"
        );
        assert_eq!(
            installer["args"],
            if expects_image_volume {
                json!(["--internal-install", "/opt/neha/bin", "/opt/neha/source"])
            } else {
                json!(["--internal-install", "/opt/neha/bin"])
            },
            "{mode:?}"
        );
        assert_eq!(installer["securityContext"]["runAsUser"], json!(10001));
        assert_eq!(installer["securityContext"]["runAsGroup"], json!(10001));
        let installer_mounts = installer["volumeMounts"].as_array().unwrap();
        assert!(
            installer_mounts
                .iter()
                .any(|mount| mount["mountPath"] == "/opt/neha/bin" && mount["readOnly"] == false),
            "{mode:?}"
        );
        let volumes = pod["spec"]["volumes"].as_array().unwrap();
        let binary_volume = volumes
            .iter()
            .find(|volume| volume["name"] == "worker-bin")
            .expect("the injected binary volume");
        assert_eq!(
            binary_volume["emptyDir"],
            json!({ "medium": "Memory", "sizeLimit": "64Mi" })
        );
        let worker = &pod["spec"]["containers"][0];
        assert_eq!(worker["image"], json!("worker:test"), "{mode:?}");
        assert_eq!(
            worker["command"],
            json!(["/opt/neha/bin/neha-worker"]),
            "{mode:?}"
        );
        assert_eq!(worker["args"], json!(["worker"]), "{mode:?}");
        let binary_mount = worker["volumeMounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|mount| mount["mountPath"] == "/opt/neha/bin")
            .expect("the read-only injected binary mount");
        assert_eq!(binary_mount["readOnly"], json!(true), "{mode:?}");

        if expects_image_volume {
            let image_volume = volumes
                .iter()
                .find(|volume| volume["name"] == "worker-bin-image")
                .expect("the trusted binary image volume");
            assert_eq!(
                image_volume["image"],
                json!({ "pullPolicy": "IfNotPresent", "reference": "neha-worker-bin:test" })
            );
            assert!(
                installer_mounts.iter().any(|mount| {
                    mount["mountPath"] == "/opt/neha/source"
                        && mount["subPath"] == "bin"
                        && mount["readOnly"] == true
                }),
                "{mode:?}"
            );
        } else {
            assert!(
                volumes.iter().all(|volume| volume.get("image").is_none()),
                "{mode:?}"
            );
        }
    }
}

#[tokio::test]
async fn injected_transfer_cleanup_and_restore_use_the_worker_binary_image() {
    let app =
        TestApp::with_worker_injection(WorkerInjectMode::InitContainer, "neha-worker-bin:test");
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.create_worker(computer, None, 1).await,
            StatusCode::CREATED,
            "{computer}"
        );
    }
    assert_eq!(
        app.worker_action(COMPUTER, "archive", Some(archive_body(COMPUTER, 1)), 2)
            .await,
        StatusCode::ACCEPTED
    );
    let archive = app
        .mock
        .get("jobs", &transfer_job_name("archive", COMPUTER, 1))
        .unwrap();
    let archive = &archive["spec"]["template"]["spec"]["containers"][0];
    assert_eq!(archive["image"], json!("neha-worker-bin:test"));
    assert_eq!(
        archive["command"],
        json!(["/bin/neha-worker", "--internal-archive-pack"])
    );
    assert!(archive.get("args").is_none());

    assert_eq!(
        app.worker_action(COMPUTER_2, "reset", None, 2).await,
        StatusCode::ACCEPTED
    );
    let cleanup = app
        .mock
        .get("jobs", &format!("neha-clean-{COMPUTER_2}-g1"))
        .unwrap();
    let cleanup = &cleanup["spec"]["template"]["spec"]["containers"][0];
    assert_eq!(cleanup["image"], json!("neha-worker-bin:test"));
    assert_eq!(
        cleanup["command"],
        json!(["/bin/neha-worker", "--internal-cleanup"])
    );
    assert!(cleanup.get("args").is_none());

    assert_eq!(
        app.worker_action(COMPUTER_3, "restore", Some(restore_body(COMPUTER_3, 1)), 2)
            .await,
        StatusCode::ACCEPTED
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER_3))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.image"],
        json!("worker:restore")
    );
    let restore = app
        .mock
        .get("jobs", &transfer_job_name("restore", COMPUTER_3, 1))
        .unwrap();
    let restore = &restore["spec"]["template"]["spec"]["containers"][0];
    assert_eq!(restore["image"], json!("neha-worker-bin:test"));
    assert_eq!(
        restore["command"],
        json!(["/bin/neha-worker", "--internal-archive-unpack"])
    );
    assert!(restore.get("args").is_none());
}

#[tokio::test]
async fn empty_worker_image_allowlist_rejects_overrides_before_creating_resources() {
    let app = TestApp::from_config(
        Config::new("neha-workers", TOKEN)
            .with_worker_image("worker:test")
            .with_public_host("neha.test"),
        REQUEST_BUDGET,
        64,
    );
    assert_eq!(
        app.create_worker(COMPUTER, None, 1).await,
        StatusCode::CREATED
    );
    assert_eq!(
        app.create_worker(COMPUTER_2, Some("worker:other"), 1).await,
        StatusCode::BAD_REQUEST
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER_2))
            .is_none(),
        "a denied override must not create a PVC"
    );
    assert_eq!(
        app.worker_action(COMPUTER_3, "restore", Some(restore_body(COMPUTER_3, 1)), 1)
            .await,
        StatusCode::BAD_REQUEST
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER_3))
            .is_none(),
        "a denied restore image must not create a PVC"
    );
}

#[tokio::test]
async fn worker_image_allowlist_admits_the_default_and_configured_prefixes() {
    let app = TestApp::from_config(
        Config::new("neha-workers", TOKEN)
            .with_worker_image("worker:test")
            .with_public_host("neha.test")
            .with_worker_image_allowlist(
                "registry.example/team/"
                    .parse()
                    .expect("a valid test allowlist"),
            ),
        REQUEST_BUDGET,
        64,
    );
    assert_eq!(
        app.create_worker(COMPUTER_4, None, 1).await,
        StatusCode::CREATED,
        "the configured default image is always allowed"
    );
    assert_eq!(
        app.create_worker(COMPUTER_2, Some("registry.example/team/python:v1"), 1)
            .await,
        StatusCode::CREATED
    );
    let mut restore = restore_body(COMPUTER, 1);
    restore["image"] = json!("registry.example/team/python:v1");
    assert_eq!(
        app.worker_action(COMPUTER, "restore", Some(restore), 1)
            .await,
        StatusCode::ACCEPTED
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.image"],
        json!("registry.example/team/python:v1")
    );
}

#[tokio::test]
async fn start_refuses_a_stored_worker_image_that_is_not_allowlisted() {
    let permissive = TestApp::new();
    assert_eq!(
        permissive
            .create_worker(COMPUTER, Some("worker:other"), 1)
            .await,
        StatusCode::CREATED
    );
    let strict = permissive.restarted_with_config(
        Config::new("neha-workers", TOKEN)
            .with_worker_image("worker:test")
            .with_public_host("neha.test"),
    );
    assert_eq!(
        strict.worker_action(COMPUTER, "start", None, 2).await,
        StatusCode::BAD_REQUEST
    );
    assert!(strict.mock.list("pods").is_empty());
}

#[tokio::test]
async fn a_pending_old_image_pod_is_recreated_with_the_new_image() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    // A Pod that never started (for example stuck in ImagePullBackOff) must not
    // hold the Worker on the previous image forever.
    app.mock
        .update_status("pods", &pod_name(COMPUTER), json!({ "phase": "Pending" }));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, Some("worker:v12"))),
        Some(3),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod_creates = || {
        app.mock
            .requests()
            .iter()
            .filter(|request| request.method == "POST" && request.path.ends_with("/pods"))
            .count()
    };
    assert_eq!(
        pod_creates(),
        2,
        "a Pending old-image Pod must be recreated with the new image"
    );
    assert_eq!(
        app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["spec"]["containers"][0]["image"],
        json!("worker:v12")
    );
}

#[tokio::test]
async fn stop_removes_only_the_pod() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("pods").is_empty());
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some()
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.epoch"],
        json!("3")
    );
}

#[tokio::test]
async fn unprovisioned_stop_and_reset_are_404_without_creating_epoch_metadata() {
    let app = TestApp::new();
    for action in ["stop", "reset"] {
        let before = app.mock.requests().len();
        assert_eq!(
            app.call("POST", &worker_uri(COMPUTER, action), None, Some(7), true,)
                .await
                .0,
            StatusCode::NOT_FOUND,
            "{action}"
        );
        assert!(
            app.mock.requests()[before..]
                .iter()
                .all(|request| request.method == "GET"),
            "{action} wrote to the API for a Worker that was never provisioned"
        );
    }
    assert!(
        app.mock.list("configmaps").is_empty(),
        "an unprovisioned Worker must not create epoch metadata"
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
}

#[tokio::test]
async fn unprovisioned_stop_and_reset_still_fence_an_older_epoch() {
    let app = TestApp::new();
    app.mock.seed(
        "configmaps",
        json!({
            "metadata": { "name": config_map_name(), "labels": { "neha.space_id": SPACE } },
            "data": { "neha.epoch": "5" },
        }),
    );
    for action in ["stop", "reset"] {
        let before = app.mock.requests().len();
        assert_eq!(
            app.call("POST", &worker_uri(COMPUTER, action), None, Some(4), true,)
                .await
                .0,
            StatusCode::CONFLICT,
            "{action} must refuse an epoch older than the Space's durable epoch"
        );
        assert!(
            app.mock.requests()[before..]
                .iter()
                .all(|request| request.method == "GET"),
            "{action} wrote to the API while fencing a stale epoch"
        );
    }
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.epoch"],
        json!("5")
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(5), true)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn worker_pod_and_cleanup_job_have_bounded_resources() {
    let app = TestApp::with_storage_size("8Gi");
    let (status, body) = app
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["spec"]["resources"]["requests"]["storage"],
        json!("8Gi")
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_eq!(
        pod["spec"]["securityContext"]["fsGroupChangePolicy"],
        json!("OnRootMismatch"),
        "a Worker Pod must not recursively chown an unchanged Workspace on wake"
    );
    let resources = &pod["spec"]["containers"][0]["resources"];
    assert_eq!(
        resources["requests"],
        json!({ "cpu": "250m", "memory": "512Mi", "ephemeral-storage": "1Gi" }),
        "Worker requests keep the Pod in the Burstable QoS class and set every \
         resource explicitly so the LimitRange defaultRequest never applies"
    );
    assert_eq!(
        resources["limits"],
        json!({ "cpu": "2", "memory": "2Gi", "ephemeral-storage": "1Gi" })
    );

    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER_2, None)),
        Some(2),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER_2, "reset"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let jobs = app.mock.list("jobs");
    assert_eq!(jobs.len(), 1);
    let cleanup = &jobs[0]["spec"]["template"]["spec"]["containers"][0]["resources"];
    assert_eq!(
        jobs[0]["spec"]["template"]["spec"]["securityContext"]["fsGroupChangePolicy"],
        json!("OnRootMismatch"),
        "a cleanup Job must not recursively chown an unchanged Workspace"
    );
    assert_eq!(
        cleanup["requests"],
        json!({ "cpu": "50m", "memory": "64Mi", "ephemeral-storage": "128Mi" }),
        "a cleanup Job must not reserve a Worker-sized scheduling slot and must \
         set every request explicitly"
    );
    assert_eq!(
        cleanup["limits"],
        json!({ "cpu": "200m", "memory": "128Mi", "ephemeral-storage": "128Mi" })
    );
}

#[tokio::test]
async fn worker_pod_forwards_the_orphan_disconnect_window_only_when_configured() {
    let default_app = TestApp::new();
    assert_eq!(
        default_app
            .call(
                "POST",
                "/v1/workers",
                Some(worker_body(COMPUTER, None)),
                Some(1),
                true,
            )
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        default_app
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let default_pod = default_app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    let default_env = default_pod["spec"]["containers"][0]["env"]
        .as_array()
        .unwrap();
    assert!(
        !default_env
            .iter()
            .any(|entry| entry["name"] == "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS"),
        "an unconfigured Supervisor leaves the Worker's own default in place: {default_env:?}"
    );

    let app = TestApp::with_orphan_disconnect_seconds(900);
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    let env = pod["spec"]["containers"][0]["env"].as_array().unwrap();
    let forwarded = env
        .iter()
        .find(|entry| entry["name"] == "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS")
        .unwrap_or_else(|| panic!("the configured orphan window is missing: {env:?}"));
    assert_eq!(forwarded["value"], json!("900"));
}

#[tokio::test]
async fn worker_pods_receive_the_egress_proxy_and_transfer_jobs_do_not() {
    let proxy = "http://proxy.internal:3128/";
    let app = TestApp::with_egress_proxy(proxy, &["corp.internal", "localhost"]);
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    let environment = pod["spec"]["containers"][0]["env"]
        .as_array()
        .expect("Worker environment");
    let value = |name: &str| {
        environment
            .iter()
            .find(|variable| variable["name"] == json!(name))
            .and_then(|variable| variable["value"].as_str())
    };
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        assert_eq!(value(name), Some(proxy), "{name}");
    }
    let expected_no_proxy =
        "localhost,127.0.0.1,::1,neha-gateway.neha-system.svc.cluster.local,corp.internal";
    assert_eq!(value("NO_PROXY"), Some(expected_no_proxy));
    assert_eq!(value("no_proxy"), Some(expected_no_proxy));
    let names: Vec<&str> = environment
        .iter()
        .map(|variable| variable["name"].as_str().expect("env name"))
        .collect();
    assert_eq!(
        names,
        [
            "NEHA_WORKER_SPACE_URL",
            "NEHA_SPACE_URL",
            "NEHA_WORKER_HOST",
            "NEHA_PUBLIC_HOST",
            "NEHA_WORKER_COMPUTER",
            "NEHA_WORKER_TOKEN",
            "NEHA_WORKER_WORKING_DIR",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "http_proxy",
            "https_proxy",
            "NO_PROXY",
            "no_proxy",
        ],
        "only the Worker contract and proxy variables are injected"
    );

    // Archive and restore Jobs never inherit the Worker proxy environment.
    let archive_app = TestApp::with_egress_proxy(proxy, &["corp.internal"]);
    archive_app
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    archive_app
        .call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    let archive_job = archive_app
        .mock
        .get("jobs", &transfer_job_name("archive", COMPUTER, 1))
        .unwrap();
    assert_eq!(
        archive_job["spec"]["template"]["spec"]["containers"][0]["env"],
        json!([{ "name": "NEHA_XFER_DIR", "value": "/run/neha-xfer" }])
    );

    let restore_app = TestApp::with_egress_proxy(proxy, &["corp.internal"]);
    restore_app
        .call(
            "POST",
            &worker_uri(COMPUTER, "restore"),
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    let restore_job = restore_app
        .mock
        .get("jobs", &transfer_job_name("restore", COMPUTER, 1))
        .unwrap();
    assert_eq!(
        restore_job["spec"]["template"]["spec"]["containers"][0]["env"],
        json!([
            { "name": "NEHA_XFER_DIR", "value": "/run/neha-xfer" },
            { "name": "NEHA_XFER_SHA256", "value": TRANSFER_SHA },
        ])
    );
}

#[tokio::test]
async fn reset_requires_no_pod_or_active_job_and_creates_a_cleanup_job() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    let jobs = app.mock.list("jobs");
    assert_eq!(jobs.len(), 1);
    let job = &jobs[0];
    assert_eq!(job["spec"]["backoffLimit"], json!(0));
    assert_eq!(job["spec"]["ttlSecondsAfterFinished"], Value::Null);
    assert_eq!(
        job["spec"]["template"]["spec"]["restartPolicy"],
        json!("Never")
    );
    assert_eq!(
        job["spec"]["template"]["spec"]["volumes"][0]["persistentVolumeClaim"]["claimName"],
        json!(pvc_name(COMPUTER))
    );
    assert!(
        job["spec"]["template"]["spec"]["containers"][0]["command"][2]
            .as_str()
            .unwrap()
            .contains("find /workspace -mindepth 1 -maxdepth 1")
    );
    app.mock
        .remove("jobs", job["metadata"]["name"].as_str().unwrap());

    seed_terminating_pod(&app.mock, COMPUTER);
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(app.mock.list("jobs").is_empty());
    app.mock.remove("pods", &pod_name(COMPUTER));

    seed_job(&app.mock, COMPUTER, "active-reset", json!({ "active": 1 }));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(4), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    app.mock.remove("jobs", "active-reset");

    seed_job(
        &app.mock,
        COMPUTER,
        "finished-reset",
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(5), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(app.mock.list("jobs").len(), 1);
}

#[tokio::test]
async fn delete_worker_reclaims_its_failed_reset_child_pod() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    seed_reset_child(&app.mock, COMPUTER, &job, "reset-child", "Failed", false);
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.list("pods").is_empty());
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert!(app.mock.list("secrets").is_empty());
}

#[tokio::test]
async fn delete_worker_purges_its_resources_and_missing_is_404() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    let uri = format!("/v1/workers/{COMPUTER}?space_id={SPACE}");
    assert_eq!(
        app.call("DELETE", &uri, None, Some(3), true).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("pods").is_empty());
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.get("configmaps", &config_map_name()).is_some());
    assert_eq!(
        app.call("DELETE", &uri, None, Some(4), true).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn space_soft_delete_retains_pvcs_until_explicit_purge() {
    let app = TestApp::new();
    for computer in [COMPUTER, COMPUTER_2] {
        let (status, body) = app
            .call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{computer}: {body}");
    }
    for computer in [COMPUTER, COMPUTER_2] {
        let (status, body) = app
            .call("POST", &worker_uri(computer, "start"), None, Some(2), true)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{computer}: {body}");
    }
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(5),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("pods").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    assert!(app.mock.list("jobs").is_empty());
    let pvcs = app.mock.list("persistentvolumeclaims");
    assert_eq!(pvcs.len(), 2);
    for pvc in pvcs {
        assert_eq!(pvc["metadata"]["annotations"]["neha.epoch"], json!("5"));
        assert!(
            pvc["metadata"]["annotations"]
                .get("neha.retain-until")
                .is_none()
        );
    }
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.epoch"],
        json!("5")
    );

    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(6),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(7), true)
        .await;
    let revived = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(revived["metadata"]["annotations"]["neha.epoch"], json!("7"));
    assert_eq!(app.mock.list("pods").len(), 1);
}

#[tokio::test]
async fn space_purge_removes_pods_jobs_pvcs_secrets_and_epoch_metadata() {
    let app = TestApp::new();
    for computer in [COMPUTER, COMPUTER_2] {
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(computer, None)),
            Some(1),
            true,
        )
        .await;
    }
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    app.call(
        "POST",
        &worker_uri(COMPUTER_2, "reset"),
        None,
        Some(2),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    for resource in ["pods", "jobs", "persistentvolumeclaims", "secrets"] {
        assert!(
            app.mock.list(resource).is_empty(),
            "{resource} survived purge"
        );
    }
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.epoch"], json!("3"));
    assert_eq!(tombstone["data"]["neha.purged"], json!("true"));
}

#[tokio::test]
async fn space_delete_defaults_to_keeping_data() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(app.mock.list("secrets").is_empty());
    assert!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]
            .get("neha.purged")
            .is_none()
    );

    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.purged"],
        json!("true")
    );
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers"),
            None,
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn space_delete_rejects_empty_repeated_or_ambiguous_keep_data() {
    let app = TestApp::new();
    for query in [
        "keep_data=",
        "keep_data=true&keep_data=false",
        "keep_data=maybe",
    ] {
        assert_eq!(
            app.call(
                "DELETE",
                &format!("/v1/spaces/{SPACE}/workers?{query}"),
                None,
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn reconciliation_preserves_a_noncanonical_zero_padded_job_name() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "DELETE",
        &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
        None,
        Some(2),
        true,
    )
    .await;
    let mut job_labels = labels(COMPUTER);
    job_labels["neha.reset-generation"] = json!("1");
    let job_name = format!("neha-clean-{COMPUTER}-g01");
    app.mock.seed(
        "jobs",
        json!({
            "metadata": { "name": job_name, "labels": job_labels },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "cleanup", "image": "worker:test" }],
                        "restartPolicy": "Never",
                        "volumes": [{
                            "name": "workspace",
                            "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                        }],
                    },
                },
            },
        }),
    );
    app.reconcile().await;
    assert!(app.mock.get("jobs", &job_name).is_some());
}

#[tokio::test]
async fn reconciliation_skips_a_foreign_worker_labeled_pvc_and_keeps_serving() {
    let app = TestApp::new();
    app.mock.seed(
        "persistentvolumeclaims",
        json!({
            "metadata": {
                "name": "business-pvc",
                "labels": { "neha.worker": "1", "neha.space_id": SPACE },
            },
            "spec": { "accessModes": ["ReadWriteOnce"], "resources": { "requests": { "storage": "1Gi" } } },
        }),
    );
    app.reconcile().await;
    assert!(
        app.mock
            .get("persistentvolumeclaims", "business-pvc")
            .is_some()
    );
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
}

#[tokio::test(start_paused = true)]
async fn intent_preparation_renews_after_a_delayed_patch() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = Arc::new(TestApp::with_clock_and_preparation(
        Arc::clone(&clock),
        Duration::from_secs(1),
    ));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app.mock.pause_before_intent_patch(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
    );
    let start_app = Arc::clone(&app);
    let start = tokio::spawn(async move {
        start_app
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(1), true)
            .await
    });
    await_reached(&reached).await;
    tokio::time::advance(Duration::from_secs(2)).await;
    clock.store(1_001, Ordering::SeqCst);
    release.notify_one();
    assert_eq!(start.await.unwrap().0, StatusCode::NO_CONTENT);
    assert_eq!(app.mock.list("pods").len(), 1);
    let timestamps: Vec<Value> = app
        .mock
        .patches()
        .into_iter()
        .filter_map(|patch| {
            patch["metadata"]["annotations"]["neha.start-intent"]
                .as_str()
                .map(|value| json!(value))
        })
        .collect();
    assert_eq!(timestamps, vec![json!("1000"), json!("1001")]);
}

#[tokio::test]
async fn intent_preparation_failure_does_not_issue_the_post() {
    let app = TestApp::with_intent_window_seconds(55);
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (status, body) = app
        .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body["error"],
        json!("the operation could not be prepared in time; retry")
    );
    assert!(app.mock.list("pods").is_empty());
}

#[tokio::test]
async fn request_resolution_keeps_an_intent_at_the_exact_window_boundary() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
        "940",
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
        "939",
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn periodic_cleanup_keeps_an_intent_at_the_exact_window_boundary() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    set_pvc_intent(&app.mock, COMPUTER, "neha.start-intent", "940");
    app.reconcile().await;
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.start-intent"],
        json!("940")
    );
    set_pvc_intent(&app.mock, COMPUTER, "neha.start-intent", "939");
    app.reconcile().await;
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]
            .get("neha.start-intent")
            .is_none()
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]
            .get("neha.has-intent")
            .is_none(),
        "clearing the last intent must remove the label"
    );
}

#[tokio::test]
async fn a_terminal_child_pod_does_not_resolve_a_worker_intent() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock
        .remove("jobs", job["metadata"]["name"].as_str().unwrap());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.reset-intent",
        &format!("{now}:1"),
    );
    app.mock.seed(
        "pods",
        json!({
            "metadata": {
                "name": format!("neha-clean-{COMPUTER}-child"),
                "labels": labels(COMPUTER),
                "ownerReferences": [{
                    "apiVersion": "batch/v1",
                    "kind": "Job",
                    "name": job["metadata"]["name"],
                    "uid": job["metadata"]["uid"],
                    "controller": true,
                }],
            },
            "spec": {
                "containers": [{ "name": "cleanup", "image": "worker:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                }],
            },
            "status": { "phase": "Succeeded" },
        }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn a_reset_intent_from_an_older_generation_is_cleared() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.reset-generation",
        "2",
    );
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.reset-intent",
        &format!("{now}:1"),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]
            .get("neha.reset-intent")
            .is_none()
    );
}

#[tokio::test]
async fn space_delete_is_strictly_204_even_when_no_worker_exists() {
    let app = TestApp::new();
    let (status, body) = app
        .call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(1),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.epoch"],
        json!("1")
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
}

#[tokio::test]
async fn concurrent_first_create_cannot_regress_the_high_water() {
    let app = Arc::new(TestApp::new());
    let (reached, release) = app.mock.pause_after_get("configmaps", &config_map_name());
    let first_app = Arc::clone(&app);
    let first = spawn_call(
        first_app,
        "POST",
        "/v1/workers".to_owned(),
        Some(worker_body(COMPUTER, None)),
        Some(10),
    );
    await_reached(&reached).await;

    let second_app = Arc::clone(&app);
    let second = spawn_call(
        second_app,
        "POST",
        "/v1/workers".to_owned(),
        Some(worker_body(COMPUTER, None)),
        Some(9),
    );
    assert_pending(&second).await;
    release.notify_one();
    assert_eq!(first.await.unwrap().0, StatusCode::CREATED);
    assert_eq!(second.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.epoch"],
        json!("10")
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.epoch"],
        json!("10")
    );
}

#[tokio::test]
async fn a_replaced_pod_survives_a_stale_stop() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    let (reached, release) = app.mock.pause_after_get("pods", &pod_name(COMPUTER));
    let stop_app = Arc::clone(&app);
    let stop = spawn_call(
        stop_app,
        "POST",
        worker_uri(COMPUTER, "stop"),
        None,
        Some(3),
    );
    await_reached(&reached).await;
    let mut replacement = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    replacement["metadata"]["labels"]["neha.space_id"] = json!(SPACE_2);
    app.mock.seed("pods", replacement);
    release.notify_one();
    assert_eq!(stop.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(
        app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["metadata"]["labels"]["neha.space_id"],
        json!(SPACE_2)
    );
}

#[tokio::test]
async fn a_replaced_pvc_survives_a_stale_purge() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app
        .mock
        .pause_after_get("persistentvolumeclaims", &pvc_name(COMPUTER));
    let purge_app = Arc::clone(&app);
    let purge = spawn_call(
        purge_app,
        "DELETE",
        format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
        None,
        Some(2),
    );
    await_reached(&reached).await;
    let replacement = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    app.mock.seed("persistentvolumeclaims", replacement);
    release.notify_one();
    assert_eq!(purge.await.unwrap().0, StatusCode::CONFLICT);
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
}

#[tokio::test]
async fn a_purge_tombstone_blocks_a_delayed_low_epoch_create() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(10),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let before = app.mock.requests().len();
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.epoch"], json!("10"));
    assert_eq!(tombstone["data"]["neha.purged"], json!("true"));
    assert!(
        app.mock.requests()[before..]
            .iter()
            .all(|request| request.method != "POST")
    );
}

#[tokio::test]
async fn a_secret_update_rechecks_the_epoch_after_observation() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let secret_name = format!("neha-tok-{COMPUTER}");
    let (reached, release) = app.mock.pause_after_get("secrets", &secret_name);
    let create_app = Arc::clone(&app);
    let create = spawn_call(
        create_app,
        "POST",
        "/v1/workers".to_owned(),
        Some(worker_body(COMPUTER, None)),
        Some(2),
    );
    await_reached(&reached).await;
    let mut config_map = app.mock.get("configmaps", &config_map_name()).unwrap();
    config_map["data"]["neha.epoch"] = json!("3");
    app.mock.seed("configmaps", config_map);
    let mut secret = app.mock.get("secrets", &secret_name).unwrap();
    secret["data"]["token"] = json!("bmV3LXRva2Vu");
    app.mock.seed("secrets", secret);
    release.notify_one();
    assert_eq!(create.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(
        app.mock.get("secrets", &secret_name).unwrap()["data"]["token"],
        json!("bmV3LXRva2Vu")
    );
}

#[tokio::test]
async fn same_epoch_start_and_reset_have_one_winner() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.supervisor.wait_cache_synced().await;
    let (reached, release) = app.mock.pause_after_list("jobs");
    let start_app = Arc::clone(&app);
    let start = spawn_call(
        start_app,
        "POST",
        worker_uri(COMPUTER, "start"),
        None,
        Some(2),
    );
    await_reached(&reached).await;
    let reset_app = Arc::clone(&app);
    let reset = spawn_call(
        reset_app,
        "POST",
        worker_uri(COMPUTER, "reset"),
        None,
        Some(2),
    );
    assert_pending(&reset).await;
    release.notify_one();
    assert_eq!(start.await.unwrap().0, StatusCode::NO_CONTENT);
    assert_eq!(reset.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(app.mock.list("pods").len(), 1);
    assert!(app.mock.list("jobs").is_empty());
}

#[tokio::test]
async fn a_double_reset_rejects_the_second_request() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.supervisor.wait_cache_synced().await;
    let (reached, release) = app.mock.pause_after_list("jobs");
    let first_app = Arc::clone(&app);
    let first = spawn_call(
        first_app,
        "POST",
        worker_uri(COMPUTER, "reset"),
        None,
        Some(2),
    );
    await_reached(&reached).await;
    let second_app = Arc::clone(&app);
    let second = spawn_call(
        second_app,
        "POST",
        worker_uri(COMPUTER, "reset"),
        None,
        Some(2),
    );
    assert_pending(&second).await;
    release.notify_one();
    assert_eq!(first.await.unwrap().0, StatusCode::ACCEPTED);
    assert_eq!(second.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(app.mock.list("jobs").len(), 1);
}

#[tokio::test]
async fn an_unlabeled_pod_mounting_the_pvc_blocks_reset() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.seed(
        "pods",
        json!({
            "metadata": { "name": "unlabeled-occupant" },
            "spec": {
                "containers": [{ "name": "occupant", "image": "other:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                }],
            },
            "status": { "phase": "Running" },
        }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(app.mock.list("jobs").is_empty());
    app.mock.remove("pods", "unlabeled-occupant");
    app.mock.seed(
        "jobs",
        json!({
            "metadata": { "name": "unlabeled-reset" },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "cleanup", "image": "worker:test" }],
                        "restartPolicy": "Never",
                        "volumes": [{
                            "name": "workspace",
                            "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                        }],
                    },
                },
            },
            "status": { "active": 1 },
        }),
    );
    app.supervisor.resync_cache().await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn start_does_not_adopt_a_pod_with_the_wrong_space_owner() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    let mut pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    pod["metadata"]["labels"]["neha.space_id"] = json!(SPACE_2);
    app.mock.seed("pods", pod);
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn a_failed_same_image_pod_is_recreated() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    let old_uid = app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["metadata"]["uid"].clone();
    app.mock
        .update_status("pods", &pod_name(COMPUTER), json!({ "phase": "Failed" }));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let new_uid = app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["metadata"]["uid"].clone();
    assert_ne!(new_uid, old_uid);
}

#[tokio::test]
async fn reset_status_reports_none_running_failed_and_complete() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let status_uri = worker_uri(COMPUTER, "reset");
    assert_eq!(
        app.call("GET", &status_uri, None, None, false).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.call(
            "GET",
            &format!("/v1/workers/{COMPUTER}/reset?space_id={SPACE_2}"),
            None,
            None,
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (status, body) = app.call("GET", &status_uri, None, None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["state"], json!("none"));
    assert_eq!(body["generation"], json!(0));

    let (status, body) = app.call("POST", &status_uri, None, Some(2), true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["generation"], json!(1));
    let (_, body) = app.call("GET", &status_uri, None, None, true).await;
    assert_eq!(body["state"], json!("running"));
    assert_eq!(body["generation"], json!(1));
    let failed_job = app.mock.list("jobs")[0]["metadata"]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    app.mock.update_status(
        "jobs",
        &failed_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &status_uri, None, None, true).await;
    assert_eq!(body["state"], json!("failed"));
    assert_eq!(body["generation"], json!(1));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );

    let (status, body) = app.call("POST", &status_uri, None, Some(3), true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["generation"], json!(2));
    let (_, body) = app.call("GET", &status_uri, None, None, true).await;
    assert_eq!(body["state"], json!("running"));
    assert_eq!(body["generation"], json!(2));
    assert!(app.mock.get("jobs", &failed_job).is_none());
    assert_eq!(app.mock.list("jobs").len(), 1);
    let complete_job = app.mock.list("jobs")[0]["metadata"]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    app.mock.update_status(
        "jobs",
        &complete_job,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &status_uri, None, None, true).await;
    assert_eq!(body["state"], json!("complete"));
    assert_eq!(body["generation"], json!(2));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("jobs").is_empty());
}

#[tokio::test]
async fn a_failed_reset_has_no_ttl_and_requires_an_explicit_retry() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let failed_job = app.mock.list("jobs")[0].clone();
    assert_eq!(failed_job["spec"]["ttlSecondsAfterFinished"], Value::Null);
    app.mock.update_status(
        "jobs",
        failed_job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    tokio::task::yield_now().await;
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("failed"));
    let (status, body) = app
        .call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["error"].as_str().unwrap().contains("reset again"));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert!(
        app.mock
            .get("jobs", failed_job["metadata"]["name"].as_str().unwrap())
            .is_none()
    );
    assert_eq!(app.mock.list("jobs").len(), 1);
}

#[tokio::test]
async fn a_completed_reset_survives_freeze_without_a_second_reset() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("complete"));
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.reset-state"],
        json!("complete")
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("complete"));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn an_active_reset_frozen_mid_flight_becomes_failed() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("failed"));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn a_failed_reset_survives_freeze_and_restore() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    app.call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("jobs").is_empty());
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("failed"));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.reset-state"],
        json!("failed")
    );
}

#[tokio::test]
async fn a_failed_retry_with_no_new_job_remains_fenced() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    app.call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    app.mock.fail_next_create("jobs");
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::BAD_GATEWAY
    );
    assert!(app.mock.list("jobs").is_empty());
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.reset-state"],
        json!("running")
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("failed"));
}

#[tokio::test]
async fn a_running_reset_without_its_job_becomes_failed() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock
        .remove("jobs", job["metadata"]["name"].as_str().unwrap());
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("failed"));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.reset-state"],
        json!("failed")
    );
}

#[tokio::test]
async fn a_completed_reset_with_a_succeeded_child_pod_allows_start() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    seed_reset_child(&app.mock, COMPUTER, &job, "reset-child", "Succeeded", false);
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.get("pods", "reset-child").is_none());
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
}

#[tokio::test]
async fn start_waits_for_a_terminal_child_pod_to_release_the_pvc() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    seed_reset_child(&app.mock, COMPUTER, &job, "reset-child", "Succeeded", false);
    let (reached, release) = app.mock.defer_next_delete("pods", "reset-child");
    let start_app = Arc::clone(&app);
    let start = spawn_call(
        start_app,
        "POST",
        worker_uri(COMPUTER, "start"),
        None,
        Some(3),
    );
    await_reached(&reached).await;
    assert_pending(&start).await;
    app.mock.remove("pods", "reset-child");
    release.notify_one();
    assert_eq!(start.await.unwrap().0, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn a_running_reset_child_pod_blocks_start() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    seed_reset_child(&app.mock, COMPUTER, &job, "reset-child", "Running", false);
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(
        app.mock
            .get("jobs", job["metadata"]["name"].as_str().unwrap())
            .is_some()
    );
    assert!(app.mock.get("pods", "reset-child").is_some());
}

#[tokio::test]
async fn a_terminating_terminal_child_pod_still_blocks_start() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let job = app.mock.list("jobs")[0].clone();
    app.mock.update_status(
        "jobs",
        job["metadata"]["name"].as_str().unwrap(),
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    seed_reset_child(&app.mock, COMPUTER, &job, "reset-child", "Succeeded", true);
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn an_unknown_terminal_pod_still_blocks_start() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.seed(
        "pods",
        json!({
            "metadata": { "name": "unknown-terminal" },
            "spec": {
                "containers": [{ "name": "other", "image": "other:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                }],
            },
            "status": { "phase": "Succeeded" },
        }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[test]
fn workspace_paths_are_derived_from_the_computer_and_space() {
    assert_eq!(
        neha::cluster::expected_workspace(COMPUTER, Some(SPACE)),
        format!("spaces/{SPACE}/workspaces/{COMPUTER}")
    );
    assert_eq!(
        neha::cluster::expected_workspace(COMPUTER, None),
        format!("workspaces/{COMPUTER}")
    );

    // A hosted workspace must stay under the Space, name its own Computer,
    // and never leave the data directory. An unhosted workspace lives at the
    // root and must use the Computer's own path.
    let refused = [
        (COMPUTER, Some(SPACE), "workspaces/../../etc".to_owned()),
        (COMPUTER, Some(SPACE), "/etc".to_owned()),
        (COMPUTER, Some(SPACE), format!("other/{COMPUTER}")),
        (COMPUTER, Some(SPACE), format!("workspaces/{COMPUTER_2}")),
        (
            COMPUTER_2,
            Some(SPACE),
            format!("spaces/{SPACE_2}/workspaces/{COMPUTER_2}"),
        ),
        (
            COMPUTER_3,
            None,
            format!("spaces/{SPACE}/workspaces/{COMPUTER_3}"),
        ),
    ];
    for (computer, space_id, workspace) in refused {
        assert_ne!(
            workspace,
            neha::cluster::expected_workspace(computer, space_id),
            "a workspace outside its Space or Computer is refused"
        );
    }
}

#[test]
fn public_hosts_follow_the_cluster_rules() {
    // Hosted public Hosts stay inside the deployment domain; the bare domain
    // is accepted for SingleOrigin, and a Hosted address is a Space address.
    let hosted = [
        ("work.neha.test", Some(SPACE), Some("neha.test:443"), true),
        ("neha.test:443", Some(SPACE), Some("neha.test:443"), true),
        ("evil.example", Some(SPACE), Some("neha.test:443"), false),
        ("neha.test", Some(SPACE), Some("neha.test"), true),
        ("neha.test:443", Some(SPACE), Some("neha.test"), true),
        (
            "bad_address.neha.test",
            Some(SPACE),
            Some("neha.test"),
            false,
        ),
        (
            "bad_address.neha.test",
            Some(SPACE),
            Some("neha.test:443"),
            false,
        ),
        (".neha.test", Some(SPACE), Some("neha.test"), false),
        ("work..neha.test", Some(SPACE), Some("neha.test"), false),
        ("ab.neha.test", Some(SPACE), Some("neha.test"), false),
        ("wörk.neha.test", Some(SPACE), Some("neha.test"), false),
        ("work.neha.test:0", Some(SPACE), Some("neha.test"), false),
        ("work.neha.test:", Some(SPACE), Some("neha.test"), false),
        (":80", Some(SPACE), Some("neha.test"), false),
        (
            "work.neha.test:65536",
            Some(SPACE),
            Some("neha.test"),
            false,
        ),
        ("work.neha.test:+80", Some(SPACE), Some("neha.test"), false),
        ("work.neha.test:abc", Some(SPACE), Some("neha.test"), false),
        (
            "work.neha.test:80:90",
            Some(SPACE),
            Some("neha.test"),
            false,
        ),
        ("work.neha.test:８０", Some(SPACE), Some("neha.test"), false),
        ("a-b.neha.test", Some(SPACE), Some("neha.test"), true),
        ("work.neha.test:65535", Some(SPACE), Some("neha.test"), true),
    ];
    for (value, space_id, base, accepted) in hosted {
        assert_eq!(
            neha::cluster::validate_public_host(value, space_id, base).is_ok(),
            accepted,
            "{value} space={space_id:?} base={base:?}"
        );
    }

    // An unhosted Host uses the Docker host rules.
    for (value, accepted) in [
        ("odd_host", true),
        ("odd_host:80", true),
        ("bad host", false),
        ("odd_host:+80", false),
    ] {
        assert_eq!(
            neha::cluster::validate_public_host(value, None, Some("neha.test")).is_ok(),
            accepted,
            "{value}"
        );
    }
}

#[tokio::test]
async fn residual_resource_mismatch_is_rejected_before_any_delete() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    app.mock
        .remove("persistentvolumeclaims", &pvc_name(COMPUTER));
    let mut secret = app
        .mock
        .get("secrets", &format!("neha-tok-{COMPUTER}"))
        .unwrap();
    secret["metadata"]["labels"]["neha.computer"] = json!(COMPUTER_2);
    app.mock.seed("secrets", secret);
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some()
    );
}

#[tokio::test]
async fn an_old_freeze_checks_the_space_epoch_before_writing_the_pvc() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(2),
        true,
    )
    .await;
    app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    let mut config_map = app.mock.get("configmaps", &config_map_name()).unwrap();
    config_map["data"]["neha.epoch"] = json!("10");
    app.mock.seed("configmaps", config_map);
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    let before = app.mock.requests().len();
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap(),
        pvc
    );
    assert!(
        app.mock.requests()[before..]
            .iter()
            .all(|request| request.method == "GET")
    );
}

#[tokio::test]
async fn a_purge_ownership_conflict_does_not_write_or_delete() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.seed(
        "pods",
        json!({
            "metadata": {
                "name": "foreign-occupant",
                "labels": {
                    "neha.worker": "1",
                    "neha.computer": COMPUTER,
                    "neha.space_id": SPACE_2,
                },
            },
            "spec": {
                "containers": [{ "name": "other", "image": "other:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                }],
            },
            "status": { "phase": "Running" },
        }),
    );
    let config_map = app.mock.get("configmaps", &config_map_name()).unwrap();
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    let before = app.mock.requests().len();
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap(),
        config_map
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap(),
        pvc
    );
    assert!(
        app.mock.requests()[before..]
            .iter()
            .all(|request| request.method == "GET")
    );
}

#[tokio::test]
async fn a_foreign_delete_does_not_advance_the_requesters_space_epoch() {
    let app = TestApp::new();
    let foreign_body = json!({
        "computer": COMPUTER,
        "workspace": format!("spaces/{SPACE_2}/workspaces/{COMPUTER}"),
        "space_id": SPACE_2,
        "public_host": "work.neha.test",
        "token": "worker-token",
    });
    assert_eq!(
        app.call("POST", "/v1/workers", Some(foreign_body), Some(1), true)
            .await
            .0,
        StatusCode::CREATED
    );
    app.call(
        "POST",
        &format!("/v1/workers/{COMPUTER}/start?space_id={SPACE_2}"),
        None,
        Some(1),
        true,
    )
    .await;
    app.mock
        .remove("persistentvolumeclaims", &pvc_name(COMPUTER));
    let before = app.mock.requests().len();
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert!(app.mock.get("configmaps", &config_map_name()).is_none());
    assert_eq!(
        app.mock
            .get("configmaps", &format!("neha-space-epoch-{SPACE_2}"))
            .unwrap()["data"]["neha.epoch"],
        json!("1")
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some()
    );
    assert!(
        app.mock.requests()[before..]
            .iter()
            .all(|request| request.method != "DELETE")
    );
}

#[tokio::test]
async fn create_only_already_exists_rereads_the_config_map_epoch() {
    let app = Arc::new(TestApp::new());
    let (reached, release) = app.mock.pause_after_get("configmaps", &config_map_name());
    let create_app = Arc::clone(&app);
    let create = spawn_call(
        create_app,
        "POST",
        "/v1/workers".to_owned(),
        Some(worker_body(COMPUTER, None)),
        Some(5),
    );
    await_reached(&reached).await;
    app.mock.seed(
        "configmaps",
        json!({
            "metadata": { "name": config_map_name(), "labels": { "neha.space_id": SPACE } },
            "data": { "neha.epoch": "10" },
        }),
    );
    release.notify_one();
    assert_eq!(create.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.epoch"],
        json!("10")
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
}

#[tokio::test]
async fn create_only_already_exists_rereads_the_pvc_epoch() {
    let app = Arc::new(TestApp::new());
    let (reached, release) = app
        .mock
        .pause_after_get("persistentvolumeclaims", &pvc_name(COMPUTER));
    let create_app = Arc::clone(&app);
    let create = spawn_call(
        create_app,
        "POST",
        "/v1/workers".to_owned(),
        Some(worker_body(COMPUTER, None)),
        Some(5),
    );
    await_reached(&reached).await;
    app.mock.seed(
        "persistentvolumeclaims",
        json!({
            "metadata": {
                "name": pvc_name(COMPUTER),
                "labels": labels(COMPUTER),
                "annotations": { "neha.epoch": "10", "neha.image": "worker:test" },
            },
            "spec": { "accessModes": ["ReadWriteOnce"], "resources": { "requests": { "storage": "10Gi" } } },
        }),
    );
    release.notify_one();
    assert_eq!(create.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.epoch"],
        json!("10")
    );
    assert!(app.mock.list("secrets").is_empty());
}

#[tokio::test]
async fn a_full_supervisor_rejects_new_work_with_429() {
    let app = Arc::new(TestApp::with_limits("neha.test", REQUEST_BUDGET, 1));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app.mock.delay_next_post("pods");
    let start_app = Arc::clone(&app);
    let start = tokio::spawn(async move {
        start_app
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
    });
    await_reached(&reached).await;
    let (status, body) = app
        .call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(body["error"].as_str().unwrap().contains("at capacity"));
    release.notify_one();
    assert_eq!(start.await.unwrap().0, StatusCode::NO_CONTENT);
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn a_timed_out_start_keeps_its_lock_until_the_pod_commit() {
    let app = Arc::new(TestApp::with_budget("neha.test", Duration::from_millis(50)));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app.mock.delay_next_post("pods");
    let start_app = Arc::clone(&app);
    let start = tokio::spawn(async move {
        start_app
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
    });
    await_reached(&reached).await;
    let (status, body) = start.await.unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("the operation continues")
    );

    let reset_app = Arc::clone(&app);
    let reset = tokio::spawn(async move {
        reset_app
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
    });
    assert_pending(&reset).await;
    release.notify_one();
    assert_eq!(reset.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(app.mock.list("pods").len(), 1);
    assert!(app.mock.list("jobs").is_empty());

    let restarted = app.restarted();
    assert_eq!(
        restarted
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(app.mock.list("pods").len(), 1);
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("pods").is_empty());
}

#[tokio::test]
async fn a_hard_exit_converges_when_the_old_post_commits_later() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app.mock.delay_next_post("pods");
    let start_app = Arc::clone(&app);
    let start = tokio::spawn(async move {
        start_app
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
    });
    await_reached(&reached).await;
    app.hard_exit();
    let restarted = app.restarted();
    assert_eq!(
        restarted
            .call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        restarted
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if app.mock.get("pods", &pod_name(COMPUTER)).is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the old API POST commits after the client exits");
    let _ = start.await;

    assert_eq!(
        restarted
            .call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("pods").is_empty());
    assert_eq!(
        restarted
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(app.mock.list("jobs").len(), 1);
}

#[tokio::test]
async fn an_unknown_first_generation_retry_keeps_one_job() {
    let app = Arc::new(TestApp::with_budget("neha.test", Duration::from_millis(50)));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app.mock.delay_next_post("jobs");
    let first_app = Arc::clone(&app);
    let first = tokio::spawn(async move {
        first_app
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
    });
    await_reached(&reached).await;
    assert_eq!(first.await.unwrap().0, StatusCode::SERVICE_UNAVAILABLE);
    let retry_app = Arc::clone(&app);
    let retry = tokio::spawn(async move {
        retry_app
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
    });
    assert_pending(&retry).await;
    release.notify_one();
    assert_eq!(retry.await.unwrap().0, StatusCode::CONFLICT);
    let jobs = app.mock.list("jobs");
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0]["metadata"]["name"],
        json!(format!("neha-clean-{COMPUTER}-g1"))
    );
    assert_eq!(
        jobs[0]["metadata"]["labels"]["neha.reset-generation"],
        json!("1")
    );
}

#[tokio::test]
async fn a_recovered_reset_reuses_and_returns_its_generation() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let mut pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    pvc["metadata"]["annotations"]["neha.reset-generation"] = json!("1");
    pvc["metadata"]["annotations"]["neha.reset-state"] = json!("running");
    app.mock.seed("persistentvolumeclaims", pvc);

    let (status, body) = app
        .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["generation"], json!(1));
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("running"));
    assert_eq!(body["generation"], json!(1));
    assert_eq!(app.mock.list("jobs").len(), 1);
}

#[tokio::test]
async fn an_old_complete_generation_does_not_mask_the_current_failure() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let mut pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    pvc["metadata"]["annotations"]["neha.reset-generation"] = json!("2");
    pvc["metadata"]["annotations"]["neha.reset-state"] = json!("failed");
    app.mock.seed("persistentvolumeclaims", pvc);
    for (generation, condition) in [(1, "Complete"), (2, "Failed")] {
        let mut labels = labels(COMPUTER);
        labels["neha.reset-generation"] = json!(generation.to_string());
        app.mock.seed(
            "jobs",
            json!({
                "metadata": {
                    "name": format!("neha-clean-{COMPUTER}-g{generation}"),
                    "labels": labels,
                },
                "spec": {
                    "template": {
                        "spec": {
                            "containers": [{ "name": "cleanup", "image": "worker:test" }],
                            "restartPolicy": "Never",
                            "volumes": [{
                                "name": "workspace",
                                "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                            }],
                        },
                    },
                },
                "status": { "active": 0, "conditions": [{ "type": condition, "status": "True" }] },
            }),
        );
    }
    let before = app.mock.requests().len();
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("failed"));
    assert!(
        app.mock.requests()[before..]
            .iter()
            .all(|request| request.method == "GET")
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn a_reset_generation_change_during_cas_is_rejected() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app
        .mock
        .pause_before_patch("persistentvolumeclaims", &pvc_name(COMPUTER));
    let reset_app = Arc::clone(&app);
    let reset = tokio::spawn(async move {
        reset_app
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(1), true)
            .await
    });
    await_reached(&reached).await;
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.reset-generation",
        "99",
    );
    release.notify_one();
    assert_eq!(reset.await.unwrap().0, StatusCode::CONFLICT);
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.reset-generation"],
        json!("99")
    );
    assert!(app.mock.list("jobs").is_empty());
}

#[tokio::test]
async fn an_expired_start_intent_is_cleared_before_stop() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.start-intent",
        "1",
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]
            .get("neha.start-intent")
            .is_none()
    );
}

#[tokio::test]
async fn reconciliation_removes_creates_that_landed_after_a_purge() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    app.mock.seed(
        "persistentvolumeclaims",
        json!({
            "metadata": {
                "name": pvc_name(COMPUTER),
                "labels": labels(COMPUTER),
                "annotations": { "neha.epoch": "1", "neha.image": "worker:test" },
            },
            "spec": { "accessModes": ["ReadWriteOnce"], "resources": { "requests": { "storage": "10Gi" } } },
        }),
    );
    app.mock.seed(
        "secrets",
        json!({
            "metadata": { "name": format!("neha-tok-{COMPUTER}"), "labels": labels(COMPUTER) },
            "data": { "token": "d29ya2VyLXRva2Vu" },
        }),
    );
    app.mock.seed(
        "pods",
        json!({
            "metadata": { "name": pod_name(COMPUTER), "labels": labels(COMPUTER) },
            "spec": {
                "containers": [{ "name": "worker", "image": "worker:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                }],
            },
        }),
    );
    let mut job_labels = labels(COMPUTER);
    job_labels["neha.reset-generation"] = json!("1");
    app.mock.seed(
        "jobs",
        json!({
            "metadata": { "name": format!("neha-clean-{COMPUTER}-g1"), "labels": job_labels },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "cleanup", "image": "worker:test" }],
                        "restartPolicy": "Never",
                        "volumes": [{
                            "name": "workspace",
                            "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                        }],
                    },
                },
            },
        }),
    );
    app.reconcile().await;
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    assert!(app.mock.list("pods").is_empty());
    assert!(app.mock.list("jobs").is_empty());
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.purged"],
        json!("true")
    );
}

#[tokio::test]
async fn reconciliation_ignores_a_noncanonical_tombstone() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.seed(
        "configmaps",
        json!({
            "metadata": { "name": "fake-epoch", "labels": { "neha.space_id": SPACE } },
            "data": { "neha.purged": "true", "neha.epoch": "99" },
        }),
    );
    app.reconcile().await;
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some()
    );
    assert!(app.mock.get("configmaps", "fake-epoch").is_some());
}

#[tokio::test]
async fn reconciliation_preserves_foreign_objects_with_only_a_space_label() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "DELETE",
        &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
        None,
        Some(2),
        true,
    )
    .await;
    let foreign_labels = json!({ "neha.space_id": SPACE });
    app.mock.seed(
        "secrets",
        json!({
            "metadata": { "name": "business-secret", "labels": foreign_labels },
            "data": { "password": "c2VjcmV0" },
        }),
    );
    app.mock.seed(
        "persistentvolumeclaims",
        json!({
            "metadata": { "name": "business-pvc", "labels": foreign_labels },
            "spec": { "accessModes": ["ReadWriteOnce"], "resources": { "requests": { "storage": "1Gi" } } },
        }),
    );
    clock.store(2_000, Ordering::SeqCst);
    app.reconcile().await;
    assert!(app.mock.get("secrets", "business-secret").is_some());
    assert!(
        app.mock
            .get("persistentvolumeclaims", "business-pvc")
            .is_some()
    );
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.purged-cleaned"], json!("true"));
    assert!(
        tombstone["metadata"]["labels"]
            .get("neha.purge-pending")
            .is_none()
    );
}

#[tokio::test]
async fn reconciliation_revalidates_identity_before_delete() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "DELETE",
        &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
        None,
        Some(2),
        true,
    )
    .await;
    app.mock.seed(
        "persistentvolumeclaims",
        json!({
            "metadata": { "name": pvc_name(COMPUTER), "labels": labels(COMPUTER) },
            "spec": { "accessModes": ["ReadWriteOnce"], "resources": { "requests": { "storage": "1Gi" } } },
        }),
    );
    let (reached, release) = app.mock.pause_after_list("persistentvolumeclaims");
    let reconcile_app = Arc::clone(&app);
    let reconcile = tokio::spawn(async move { reconcile_app.reconcile().await });
    await_reached(&reached).await;
    app.mock.update_labels(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        json!({ "neha.space_id": SPACE }),
    );
    release.notify_one();
    reconcile.await.unwrap();
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
}

#[tokio::test]
async fn the_reflector_cache_reports_sync_and_watches_pods_and_jobs() {
    let app = TestApp::new();
    assert!(!app.supervisor.cache_synced());
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;
    assert!(app.supervisor.cache_synced());

    app.mock.clear_requests();
    app.supervisor.resync_cache().await;
    assert!(app.supervisor.cache_synced());
    await_reflector_watches(&app).await;
    let requests = app.mock.requests();
    for resource in ["pods", "jobs"] {
        assert!(
            requests.iter().any(|request| {
                request.method == "GET"
                    && request.path.ends_with(&format!("/{resource}"))
                    && request
                        .query
                        .as_deref()
                        .is_some_and(|query| query.contains("watch=true"))
            }),
            "the {resource} reflector did not open a watch"
        );
    }

    app.supervisor.stop_cache();
    assert!(!app.supervisor.cache_synced());
}

#[tokio::test]
async fn concurrent_worker_lifecycle_never_lists_the_whole_namespace() {
    let app = Arc::new(TestApp::with_limits("neha.test", REQUEST_BUDGET, 128));
    let mut workers = Vec::new();
    for index in 0..100 {
        let computer = computer_id(index);
        let space = space_id(index);
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body_in(&space, &computer)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
        workers.push((computer, space));
    }
    app.supervisor.wait_cache_synced().await;
    app.mock.clear_requests();

    let mut tasks = Vec::new();
    for (index, (computer, space)) in workers.iter().enumerate() {
        let action = if index % 2 == 0 { "start" } else { "reset" };
        tasks.push(spawn_call(
            Arc::clone(&app),
            "POST",
            format!("/v1/workers/{computer}/{action}?space_id={space}"),
            None,
            Some(2),
        ));
    }
    for (index, task) in tasks.into_iter().enumerate() {
        let expected = if index % 2 == 0 {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::ACCEPTED
        };
        assert_eq!(task.await.unwrap().0, expected);
    }
    assert_no_full_namespace_lists(&app);

    app.mock.clear_requests();
    let mut deletions = Vec::new();
    for (computer, space) in &workers {
        deletions.push(spawn_call(
            Arc::clone(&app),
            "DELETE",
            format!("/v1/workers/{computer}?space_id={space}"),
            None,
            Some(3),
        ));
    }
    for task in deletions {
        assert_eq!(task.await.unwrap().0, StatusCode::NO_CONTENT);
    }
    assert_no_full_namespace_lists(&app);
}

#[tokio::test]
async fn freshly_written_labeled_objects_are_visible_when_the_watch_lags() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.supervisor.wait_cache_synced().await;
    app.mock.suppress_watch_events();

    // The reset Job is written after the cache synced and the watch never
    // delivers it, so a cache-only deletion would leave it behind.
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    app.mock.clear_requests();
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        app.mock.list("jobs").is_empty(),
        "the freshly created reset Job was missed"
    );
    assert!(
        app.mock.requests().iter().any(|request| {
            request.method == "GET"
                && request.path.ends_with("/jobs")
                && request
                    .query
                    .as_deref()
                    .is_some_and(|query| query.contains("labelSelector=neha.computer"))
        }),
        "the reset Job must be found by its label query"
    );

    // The same applies to a Pod: occupancy is read with the label query, not
    // from the stale cache.
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER_2, None)),
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            None,
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER_2, "reset"),
            None,
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn writing_and_expiring_an_intent_moves_the_label() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;

    // A failed Pod create leaves the prepared start intent behind.
    app.mock.fail_next_create("pods");
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(1), true)
            .await
            .0,
        StatusCode::BAD_GATEWAY
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.start-intent"],
        json!("1000")
    );
    assert_eq!(pvc["metadata"]["labels"]["neha.has-intent"], json!("1"));

    clock.store(2_000, Ordering::SeqCst);
    app.reconcile().await;
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.start-intent")
            .is_none()
    );
    assert!(pvc["metadata"]["labels"].get("neha.has-intent").is_none());
}

#[tokio::test]
async fn periodic_reconciliation_cleans_a_purged_tombstone_and_stops_scanning_it() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(
        tombstone["metadata"]["labels"]["neha.purge-pending"],
        json!("1")
    );
    assert_eq!(tombstone["data"]["neha.purged-at"], json!("1000"));
    assert!(tombstone["data"].get("neha.purged-cleaned").is_none());

    app.reconcile().await;
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert!(
        tombstone["data"].get("neha.purged-cleaned").is_none(),
        "a purge must wait one quiescence window before it is marked cleaned"
    );
    assert_eq!(
        tombstone["metadata"]["labels"]["neha.purge-pending"],
        json!("1")
    );

    clock.store(1_061, Ordering::SeqCst);
    app.reconcile().await;
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert!(
        tombstone["metadata"]["labels"]
            .get("neha.purge-pending")
            .is_none()
    );
    assert_eq!(tombstone["data"]["neha.purged"], json!("true"));
    assert_eq!(tombstone["data"]["neha.purged-cleaned"], json!("true"));

    app.mock.clear_requests();
    app.reconcile().await;
    app.reconcile().await;
    let requests = app.mock.requests();
    assert_eq!(
        requests.len(),
        12,
        "a cleaned tombstone and a healthy PVC must cost only six label queries per pass \
         (tombstones, intents, transfer Jobs, transfer Secrets, transfer-indexed PVCs, hold Pods): {requests:?}"
    );
    assert!(requests.iter().all(|request| {
        request.method == "GET"
            && request
                .query
                .as_deref()
                .is_some_and(|query| query.contains("labelSelector="))
    }));
}

#[tokio::test(start_paused = true)]
async fn a_rejected_watch_keeps_the_cache_unsynced_and_backs_off() {
    let app = TestApp::new();
    app.mock.reject_watch_requests("pods", 403);
    app.supervisor.start_cache();
    settle().await;
    assert!(
        !app.supervisor.cache_synced(),
        "a successful list without an open watch must not mark the cache fresh"
    );
    assert_eq!(
        app.call("GET", "/readyz", None, None, false).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let (lists, watches) = reflector_requests(&app, "pods");
    assert!(
        lists >= 1 && watches >= 1,
        "the reflector must attempt both list and watch"
    );

    for _ in 0..100 {
        tokio::time::advance(Duration::from_millis(50)).await;
        settle().await;
    }
    let (_, watches) = reflector_requests(&app, "pods");
    assert!(
        (2..=8).contains(&watches),
        "the rejected watch retried {watches} times in five seconds; backoff is missing or too aggressive"
    );

    app.mock.accept_watch_requests("pods");
    for _ in 0..120 {
        if app.supervisor.cache_synced() {
            break;
        }
        tokio::time::advance(Duration::from_millis(100)).await;
        settle().await;
    }
    assert!(
        app.supervisor.cache_synced(),
        "the cache must recover once the watch is allowed"
    );
    assert_eq!(
        app.call("GET", "/readyz", None, None, false).await.0,
        StatusCode::OK
    );
}

#[tokio::test(start_paused = true)]
async fn an_expired_watch_clears_readiness_until_the_relist_completes() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;
    assert!(app.supervisor.cache_synced());
    let (lists_before, _) = reflector_requests(&app, "pods");

    app.mock.expire_watches("pods");
    settle().await;
    assert!(
        !app.supervisor.cache_synced(),
        "an expired watch must clear the synced bit"
    );
    assert_eq!(
        app.call("GET", "/readyz", None, None, false).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    seed_unlabeled_pod(&app.mock, COMPUTER);
    let reset_app = Arc::clone(&app);
    let reset_uri = worker_uri(COMPUTER, "reset");
    let reset = tokio::spawn(async move {
        reset_app
            .call("POST", &reset_uri, None, Some(2), true)
            .await
    });
    settle().await;
    assert!(
        !reset.is_finished(),
        "a mutation must wait for the resync barrier"
    );

    for _ in 0..100 {
        if app.supervisor.cache_synced() {
            break;
        }
        tokio::time::advance(Duration::from_millis(50)).await;
        settle().await;
    }
    assert_eq!(
        reset.await.unwrap().0,
        StatusCode::CONFLICT,
        "the relisted cache must contain the Pod created during the resync window"
    );
    assert!(app.supervisor.cache_synced());
    let (lists_after, _) = reflector_requests(&app, "pods");
    assert!(
        lists_after > lists_before,
        "the relist must list the Pods again"
    );
}

#[tokio::test(start_paused = true)]
async fn a_disconnected_watch_clears_readiness_and_reconnects() {
    let app = TestApp::new();
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;
    let (_, watches_before) = reflector_requests(&app, "jobs");
    app.mock.disconnect_watches("jobs");
    settle().await;
    assert!(
        !app.supervisor.cache_synced(),
        "a closed watch stream must clear the synced bit"
    );
    for _ in 0..100 {
        if app.supervisor.cache_synced() {
            break;
        }
        tokio::time::advance(Duration::from_millis(50)).await;
        settle().await;
    }
    assert!(
        app.supervisor.cache_synced(),
        "the reflector must reconnect after a closed stream"
    );
    let (_, watches_after) = reflector_requests(&app, "jobs");
    assert!(
        watches_after > watches_before,
        "the reflector must open a new watch"
    );
}

#[tokio::test]
async fn the_single_replica_loop_is_inert_when_leader_election_is_enabled() {
    let config = Config::new("neha-workers", TOKEN)
        .with_worker_image("worker:test")
        .with_runtime_class("kata")
        .with_space_url("http://neha-gateway.neha-system.svc.cluster.local")
        .with_public_host("neha.test")
        .with_leader_election(
            "supervisor-a",
            "127.0.0.1:8787".parse().expect("an address"),
        );
    let app = TestApp::from_config(config, REQUEST_BUDGET, 64);
    app.mock.seed(
        "persistentvolumeclaims",
        json!({
            "metadata": {
                "name": pvc_name(COMPUTER),
                "labels": labels(COMPUTER),
                "annotations": { "neha.start-intent": "1000" },
            },
            "spec": {
                "accessModes": ["ReadWriteOnce"],
                "resources": { "requests": { "storage": "1Gi" } },
            },
        }),
    );
    let task = app.supervisor.clone().spawn_reconciliation();
    settle().await;
    assert!(
        task.is_finished(),
        "the single-replica loop must not run under Leader election"
    );
    assert!(
        app.mock.requests().is_empty(),
        "the single-replica loop must not scan under Leader election"
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert!(pvc["metadata"]["labels"].get("neha.has-intent").is_none());
}

#[tokio::test]
async fn purge_cleaning_requires_a_final_empty_confirmation() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = Arc::new(TestApp::with_clock(Arc::clone(&clock)));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "DELETE",
        &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
        None,
        Some(2),
        true,
    )
    .await;
    clock.store(2_000, Ordering::SeqCst);
    let (reached, release) = app.mock.pause_after_list("persistentvolumeclaims");
    let reconcile_app = Arc::clone(&app);
    let reconcile = tokio::spawn(async move { reconcile_app.reconcile().await });
    await_reached(&reached).await;
    // A late create lands after the initial empty PVC list.
    seed_pvc(&app.mock, COMPUTER, SPACE);
    release.notify_one();
    reconcile.await.unwrap();
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(
        tombstone["metadata"]["labels"]["neha.purge-pending"],
        json!("1"),
        "a late object found by the final confirmation must keep the tombstone pending"
    );
    assert!(tombstone["data"].get("neha.purged-cleaned").is_none());
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );

    app.reconcile().await;
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_none()
    );
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.purged-cleaned"], json!("true"));
    assert!(
        tombstone["metadata"]["labels"]
            .get("neha.purge-pending")
            .is_none()
    );
}

#[tokio::test]
async fn a_delayed_old_create_landing_after_the_purge_is_cleaned_before_cleaning() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let old = Arc::new(TestApp::with_clock(Arc::clone(&clock)));
    let new = Arc::new(old.restarted());
    let (reached, release) = old.mock.delay_next_post("persistentvolumeclaims");
    let old_app = Arc::clone(&old);
    let create = tokio::spawn(async move {
        old_app
            .call(
                "POST",
                "/v1/workers",
                Some(worker_body(COMPUTER, None)),
                Some(1),
                true,
            )
            .await
    });
    await_reached(&reached).await;

    // The new Leader purges the Space while the old create is still in flight.
    assert_eq!(
        new.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    clock.store(1_010, Ordering::SeqCst);
    new.reconcile().await;
    let tombstone = new.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(
        tombstone["metadata"]["labels"]["neha.purge-pending"],
        json!("1")
    );
    assert!(tombstone["data"].get("neha.purged-cleaned").is_none());

    // Release the accepted create: it lands after the first empty observation.
    release.notify_one();
    let _ = create.await.unwrap();
    assert!(
        new.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some(),
        "the delayed create must have landed"
    );

    new.reconcile().await;
    assert!(
        new.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_none(),
        "the next scan must delete the late object"
    );
    let tombstone = new.mock.get("configmaps", &config_map_name()).unwrap();
    assert!(
        tombstone["data"].get("neha.purged-cleaned").is_none(),
        "the quiescence window has not elapsed yet"
    );

    clock.store(1_061, Ordering::SeqCst);
    new.reconcile().await;
    let tombstone = new.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.purged-cleaned"], json!("true"));
    assert!(
        tombstone["metadata"]["labels"]
            .get("neha.purge-pending")
            .is_none()
    );
}

#[tokio::test]
async fn re_purging_a_cleaned_tombstone_rearms_the_pending_scan() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "DELETE",
        &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
        None,
        Some(2),
        true,
    )
    .await;
    clock.store(1_100, Ordering::SeqCst);
    app.reconcile().await;
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.purged-cleaned"], json!("true"));
    assert!(
        tombstone["metadata"]["labels"]
            .get("neha.purge-pending")
            .is_none()
    );

    clock.store(1_200, Ordering::SeqCst);
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(
        tombstone["metadata"]["labels"]["neha.purge-pending"],
        json!("1"),
        "a repeated purge must re-arm the periodic scan"
    );
    assert!(tombstone["data"].get("neha.purged-cleaned").is_none());
    assert_eq!(tombstone["data"]["neha.purged-at"], json!("1200"));

    // A residue survives the retry as if its delete failed halfway.
    seed_pvc(&app.mock, COMPUTER, SPACE);
    app.reconcile().await;
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_none(),
        "the re-armed scan must delete the residue"
    );
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert!(tombstone["data"].get("neha.purged-cleaned").is_none());

    clock.store(1_300, Ordering::SeqCst);
    app.reconcile().await;
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.purged-cleaned"], json!("true"));
    assert!(
        tombstone["metadata"]["labels"]
            .get("neha.purge-pending")
            .is_none()
    );
}

#[tokio::test]
async fn a_stale_cached_pod_does_not_false_conflict_after_its_deletion() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    app.supervisor.resync_cache().await;
    app.mock.suppress_watch_events();
    app.mock.remove("pods", &pod_name(COMPUTER));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::ACCEPTED,
        "a stale cached Pod whose authoritative GET returns 404 must not block the reset"
    );
}

#[tokio::test]
async fn an_unlabeled_foreign_pod_blocks_delete_worker() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    seed_unlabeled_pod(&app.mock, COMPUTER);
    app.supervisor.resync_cache().await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn delete_worker_finds_a_legacy_named_job_by_prefix_without_listing() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.seed(
        "jobs",
        json!({
            "metadata": { "name": format!("neha-clean-{COMPUTER}-g9") },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "cleanup", "image": "worker:test" }],
                        "restartPolicy": "Never",
                    },
                },
            },
        }),
    );
    app.supervisor.resync_cache().await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT,
        "the prefixed Job must be found through the name index and rejected for missing labels"
    );
}

#[tokio::test]
async fn archive_requires_a_provisioned_worker_and_rejects_invalid_requests() {
    let app = TestApp::new();
    let archive_uri = worker_uri(COMPUTER, "archive");
    assert_eq!(
        app.call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            false,
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            None,
            true,
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NOT_FOUND,
        "an unprovisioned Worker has no PVC to archive"
    );
    assert_eq!(
        app.call("GET", &archive_uri, None, None, true).await.0,
        StatusCode::NOT_FOUND
    );
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    assert!(app.mock.list("configmaps").is_empty());

    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let mut wrong_workspace = archive_body(COMPUTER, 1);
    wrong_workspace["workspace"] = json!(format!("workspaces/{COMPUTER}"));
    let mut zero_generation = archive_body(COMPUTER, 1);
    zero_generation["generation"] = json!(0);
    let mut bad_url = archive_body(COMPUTER, 1);
    bad_url["url"] = json!("ftp://s3.neha.test/archive");
    let mut malformed_parts = archive_body(COMPUTER, 1);
    malformed_parts["multipart_parts"] = json!([{"uri":false}]);
    let mut oversized_manifest = archive_body(COMPUTER, 1);
    oversized_manifest["multipart_parts"] = json!(vec![
        json!({"uri":format!("https://s3.neha.test/{}", "x".repeat(800))});
        1024
    ]);
    let mut bad_header_name = archive_body(COMPUTER, 1);
    bad_header_name["headers"] = json!({ "bad header": "1" });
    let mut bad_header_value = archive_body(COMPUTER, 1);
    bad_header_value["headers"] = json!({ "x-sig": "a\r\nb" });
    let mut bad_header_control = archive_body(COMPUTER, 1);
    bad_header_control["headers"] = json!({ "x-sig": "a\u{1f}b" });
    let mut bad_header_del = archive_body(COMPUTER, 1);
    bad_header_del["headers"] = json!({ "x-sig": "a\u{7f}b" });
    let mut bad_header_obs_text = archive_body(COMPUTER, 1);
    bad_header_obs_text["headers"] = json!({ "x-sig": "caf\u{e9}" });
    let mut bad_header_high_byte = archive_body(COMPUTER, 1);
    bad_header_high_byte["headers"] = json!({ "x-sig": "\u{ff}" });
    let mut missing_generation = archive_body(COMPUTER, 1);
    missing_generation
        .as_object_mut()
        .unwrap()
        .remove("generation");
    for body in [
        wrong_workspace,
        zero_generation,
        bad_url,
        malformed_parts,
        oversized_manifest,
        bad_header_name,
        bad_header_value,
        bad_header_control,
        bad_header_del,
        bad_header_obs_text,
        bad_header_high_byte,
        missing_generation,
    ] {
        assert_eq!(
            app.call("POST", &archive_uri, Some(body.clone()), Some(2), true)
                .await
                .0,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }
    let (status, _) = app
        .call(
            "POST",
            &format!("/v1/workers/{COMPUTER}/archive?space_id={SPACE_2}"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        app.call(
            "POST",
            &format!("/v1/workers/{COMPUTER}/archive"),
            Some(json!([])),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert!(app.mock.list("jobs").is_empty());
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some()
    );
    assert_eq!(app.mock.list("secrets").len(), 1);
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]
            .get("neha.archive-generation")
            .is_none()
    );
}

#[tokio::test]
async fn archive_and_restore_reject_a_purged_space_and_a_stale_epoch() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT,
        "a purged Space must refuse archive"
    );
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "restore"),
            Some(restore_body(COMPUTER, 1)),
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT,
        "a purged Space must refuse restore"
    );
    assert!(app.mock.list("jobs").is_empty());

    let stale_archive = TestApp::new();
    stale_archive
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(5),
            true,
        )
        .await;
    assert_eq!(
        stale_archive
            .call(
                "POST",
                &worker_uri(COMPUTER, "archive"),
                Some(archive_body(COMPUTER, 1)),
                Some(4),
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(stale_archive.mock.list("jobs").is_empty());

    let stale_restore = TestApp::new();
    stale_restore
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(5),
            true,
        )
        .await;
    assert_eq!(
        stale_restore
            .call(
                "DELETE",
                &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
                None,
                Some(5),
                true,
            )
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        stale_restore
            .call(
                "POST",
                &worker_uri(COMPUTER, "restore"),
                Some(restore_body(COMPUTER, 1)),
                Some(4),
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT,
        "restore must not create a PVC with a stale epoch"
    );
    assert!(stale_restore.mock.list("persistentvolumeclaims").is_empty());
}

#[tokio::test]
async fn cancel_archive_fences_a_wake_and_preserves_its_volume() {
    let app = TestApp::new();
    create_worker(&app).await;
    let archive = worker_uri(COMPUTER, "archive");
    let request = archive_body(COMPUTER, 7);
    let claim = || {
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()
    };
    let original = claim();
    assert_eq!(
        app.call("POST", &archive, Some(request.clone()), Some(3), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    let job = transfer_job_name("archive", COMPUTER, 7);
    let secret = transfer_secret_name(COMPUTER, 7);
    let cancel = format!("{archive}&generation=7");
    for (url, epoch, expected) in [
        (archive.clone(), 3, StatusCode::BAD_REQUEST),
        (
            format!("{archive}&generation=0"),
            3,
            StatusCode::BAD_REQUEST,
        ),
        (format!("{archive}&generation=6"), 3, StatusCode::CONFLICT),
        (cancel.clone(), 2, StatusCode::CONFLICT),
    ] {
        assert_eq!(
            app.call("DELETE", &url, None, Some(epoch), true).await.0,
            expected
        );
    }
    assert!(app.mock.get("jobs", &job).is_some());
    assert!(app.mock.get("secrets", &secret).is_some());
    for _ in 0..2 {
        assert_eq!(
            app.call("DELETE", &cancel, None, Some(3), true).await.0,
            StatusCode::NO_CONTENT
        );
    }
    assert!(app.mock.get("jobs", &job).is_none());
    assert!(app.mock.get("secrets", &secret).is_none());
    let after = claim();
    assert_eq!(after["metadata"]["uid"], original["metadata"]["uid"]);
    assert!(after["metadata"]["labels"].get("neha.transfer").is_none());
    assert_eq!(
        app.call("POST", &archive, Some(request), Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT,
        "a delayed retry cannot revive the cancelled upload"
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(claim()["metadata"]["uid"], original["metadata"]["uid"]);
}

#[tokio::test]
async fn cancel_archive_retries_harmless_job_status_conflict_and_preserves_completed_race() {
    // (a) A harmless status update (active: 1) changes resourceVersion between
    // GET and DELETE; cancel_archive_worker re-fetches, confirms the Job is
    // still uncommitted, and deletes it.
    let app = Arc::new(TestApp::new());
    create_worker(&app).await;
    let archive = worker_uri(COMPUTER, "archive");
    let cancel = format!("{archive}&generation=7");
    assert_eq!(
        app.call(
            "POST",
            &archive,
            Some(archive_body(COMPUTER, 7)),
            Some(3),
            true
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let job = transfer_job_name("archive", COMPUTER, 7);
    let secret = transfer_secret_name(COMPUTER, 7);
    let (reached, release) = app.mock.pause_after_get("jobs", &job);
    let task = spawn_call(Arc::clone(&app), "DELETE", cancel.clone(), None, Some(3));
    await_reached(&reached).await;
    app.mock.update_status("jobs", &job, json!({ "active": 1 }));
    release.notify_one();
    assert_eq!(task.await.unwrap().0, StatusCode::NO_CONTENT);
    assert!(app.mock.get("jobs", &job).is_none());
    assert!(app.mock.get("secrets", &secret).is_none());
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );

    // (b) If the Job reaches Complete=True in the same race window, the retry
    // must return 409 Conflict and preserve the completed Job evidence.
    let app = Arc::new(TestApp::new());
    create_worker(&app).await;
    assert_eq!(
        app.call(
            "POST",
            &archive,
            Some(archive_body(COMPUTER, 7)),
            Some(3),
            true
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let (reached, release) = app.mock.pause_after_get("jobs", &job);
    let task = spawn_call(Arc::clone(&app), "DELETE", cancel, None, Some(3));
    await_reached(&reached).await;
    app.mock.update_status(
        "jobs",
        &job,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    release.notify_one();
    assert_eq!(task.await.unwrap().0, StatusCode::CONFLICT);
    assert!(
        app.mock.get("jobs", &job).is_some(),
        "a completed archive Job must survive a racing cancellation"
    );
}

#[tokio::test]
async fn cancel_archive_waits_for_a_fresh_intent_to_expire() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    create_worker(&app).await;
    let archive = worker_uri(COMPUTER, "archive");
    let cancel = format!("{archive}&generation=7");
    app.mock.fail_next_create("jobs");
    assert_eq!(
        app.call(
            "POST",
            &archive,
            Some(archive_body(COMPUTER, 7)),
            Some(2),
            true
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY,
        "the archive POST lands its intent and Secret before the Job fails"
    );
    let claim = || {
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .expect("the Worker PVC exists")
    };
    assert_eq!(
        claim()["metadata"]["annotations"]["neha.archive-intent"],
        json!("1000:7")
    );
    assert_eq!(
        app.call("DELETE", &cancel, None, Some(2), true).await.0,
        StatusCode::SERVICE_UNAVAILABLE,
        "a fresh Job-less archive intent fences cancellation"
    );
    let pvc = claim();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.archive-intent"],
        json!("1000:7"),
        "the unresolved intent must survive cancellation"
    );
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.cancelled-archive-generation"],
        json!("7")
    );
    assert_eq!(pvc["metadata"]["labels"]["neha.has-intent"], json!("1"));
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 7))
            .is_none(),
        "cancellation still removes the transfer Secret before waiting"
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER, 7))
            .is_none()
    );

    clock.store(1_060, Ordering::SeqCst);
    assert_eq!(
        app.call("DELETE", &cancel, None, Some(2), true).await.0,
        StatusCode::SERVICE_UNAVAILABLE,
        "an intent exactly at the window boundary stays unresolved"
    );
    clock.store(1_061, Ordering::SeqCst);
    assert_eq!(
        app.call("DELETE", &cancel, None, Some(2), true).await.0,
        StatusCode::NO_CONTENT
    );
    let pvc = claim();
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.archive-intent")
            .is_none()
    );
    assert!(pvc["metadata"]["labels"].get("neha.has-intent").is_none());
    assert!(
        pvc["metadata"]["labels"].get("neha.transfer").is_none(),
        "the expired, Job-less intent releases the transfer index label"
    );
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.archive-generation"],
        json!("7")
    );
}

#[tokio::test]
async fn cancel_archive_retries_a_pvc_patch_conflict_and_rechecks_the_epoch() {
    let app = TestApp::new();
    create_worker(&app).await;
    let archive = worker_uri(COMPUTER, "archive");
    let cancel = format!("{archive}&generation=7");
    assert_eq!(
        app.call(
            "POST",
            &archive,
            Some(archive_body(COMPUTER, 7)),
            Some(2),
            true
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    app.mock.conflict_next_patch("persistentvolumeclaims");
    assert_eq!(
        app.call("DELETE", &cancel, None, Some(2), true).await.0,
        StatusCode::NO_CONTENT,
        "the cancellation fence re-reads the PVC after a conflict"
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.cancelled-archive-generation"],
        json!("7")
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER, 7))
            .is_none()
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 7))
            .is_none()
    );

    let app = TestApp::new();
    create_worker(&app).await;
    assert_eq!(
        app.call(
            "POST",
            &archive,
            Some(archive_body(COMPUTER, 7)),
            Some(2),
            true
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    app.mock
        .conflict_next_patch_with_epoch("persistentvolumeclaims", 9);
    assert_eq!(
        app.call("DELETE", &cancel, None, Some(2), true).await.0,
        StatusCode::CONFLICT,
        "an epoch that advanced during the fence retry fails closed"
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(pvc["metadata"]["annotations"]["neha.epoch"], json!("9"));
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.cancelled-archive-generation")
            .is_none()
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER, 7))
            .is_some()
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 7))
            .is_some()
    );
}

#[tokio::test]
async fn cancel_archive_fence_rechecks_owner_uid_and_generation_after_a_conflict() {
    for mutate in [
        (|mock: &MockK8s| {
            mock.update_labels(
                "persistentvolumeclaims",
                &pvc_name(COMPUTER),
                labels_in(SPACE_2, COMPUTER),
            );
        }) as fn(&MockK8s),
        |mock| {
            mock.remove("persistentvolumeclaims", &pvc_name(COMPUTER));
            seed_pvc(mock, COMPUTER, SPACE);
        },
        |mock| {
            mock.update_annotation(
                "persistentvolumeclaims",
                &pvc_name(COMPUTER),
                "neha.archive-generation",
                "8",
            );
        },
    ] {
        let app = Arc::new(TestApp::new());
        create_worker(&app).await;
        let archive = worker_uri(COMPUTER, "archive");
        assert_eq!(
            app.call(
                "POST",
                &archive,
                Some(archive_body(COMPUTER, 7)),
                Some(2),
                true
            )
            .await
            .0,
            StatusCode::ACCEPTED
        );
        let (reached, release) = app
            .mock
            .pause_before_patch("persistentvolumeclaims", &pvc_name(COMPUTER));
        let task = spawn_call(
            Arc::clone(&app),
            "DELETE",
            format!("{archive}&generation=7"),
            None,
            Some(2),
        );
        await_reached(&reached).await;
        mutate(&app.mock);
        release.notify_one();
        assert_eq!(
            task.await.unwrap().0,
            StatusCode::CONFLICT,
            "the fence retry must fail closed when the PVC identity or generation changed"
        );
        let pvc = app
            .mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .expect("the changed PVC remains");
        assert!(
            pvc["metadata"]["annotations"]
                .get("neha.cancelled-archive-generation")
                .is_none()
        );
        assert!(
            app.mock
                .get("jobs", &transfer_job_name("archive", COMPUTER, 7))
                .is_some()
        );
    }
}

#[tokio::test]
async fn archive_creates_a_fenced_transfer_job_and_secret_without_exposing_credentials() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let archive_uri = worker_uri(COMPUTER, "archive");
    let (status, body) = app
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));

    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.archive-generation"],
        json!("1")
    );
    assert_eq!(pvc["metadata"]["annotations"]["neha.epoch"], json!("2"));
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.archive-intent")
            .is_none()
    );
    assert!(pvc["metadata"]["labels"].get("neha.has-intent").is_none());
    assert_eq!(pvc["metadata"]["labels"]["neha.transfer"], json!("1"));

    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    let labels = json!({
        "neha.worker": "1",
        "neha.role": "transfer",
        "neha.computer": COMPUTER,
        "neha.space_id": SPACE,
        "neha.archive-generation": "1",
    });
    assert_eq!(job["metadata"]["labels"], labels);
    assert_eq!(job["spec"]["template"]["metadata"]["labels"], labels);
    assert_eq!(job["spec"]["backoffLimit"], json!(0));
    assert_eq!(job["spec"]["activeDeadlineSeconds"], json!(1800));
    assert_eq!(job["spec"]["ttlSecondsAfterFinished"], Value::Null);
    let pod_template = &job["spec"]["template"]["spec"];
    assert_eq!(pod_template["automountServiceAccountToken"], json!(false));
    assert_eq!(pod_template["restartPolicy"], json!("Never"));
    assert_eq!(pod_template["runtimeClassName"], json!("kata"));
    assert_eq!(pod_template["hostNetwork"], Value::Null);
    assert!(pod_template.get("hostPath").is_none());
    assert_eq!(
        pod_template["securityContext"],
        json!({
            "fsGroup": 10001,
            "fsGroupChangePolicy": "OnRootMismatch",
            "runAsGroup": 10001,
            "runAsNonRoot": true,
            "runAsUser": 10001,
            "seccompProfile": { "type": "RuntimeDefault" },
        })
    );
    let container = &pod_template["containers"][0];
    assert_eq!(container["name"], json!("transfer"));
    assert_eq!(container["image"], json!("worker:test"));
    assert_eq!(container["imagePullPolicy"], json!("IfNotPresent"));
    assert_eq!(
        container["command"],
        json!(["/usr/local/bin/neha-worker", "--internal-archive-pack"])
    );
    assert_eq!(
        container["env"],
        json!([{ "name": "NEHA_XFER_DIR", "value": "/run/neha-xfer" }])
    );
    assert_eq!(
        container["securityContext"],
        json!({
            "allowPrivilegeEscalation": false,
            "capabilities": { "drop": ["ALL"] },
            "privileged": false,
            "readOnlyRootFilesystem": true,
            "runAsGroup": 10001,
            "runAsNonRoot": true,
            "runAsUser": 10001,
        })
    );
    assert_eq!(
        container["resources"],
        json!({
            "requests": { "cpu": "100m", "memory": "128Mi", "ephemeral-storage": "128Mi" },
            "limits": { "cpu": "1", "memory": "1Gi", "ephemeral-storage": "1Gi" },
        })
    );
    assert_eq!(
        container["volumeMounts"],
        json!([
            { "name": "workspace", "mountPath": "/workspace", "readOnly": true },
            { "name": "xfer", "mountPath": "/run/neha-xfer", "readOnly": true },
        ])
    );
    assert_eq!(
        pod_template["volumes"],
        json!([
            {
                "name": "workspace",
                "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER), "readOnly": true },
            },
            {
                "name": "xfer",
                "secret": { "secretName": transfer_secret_name(COMPUTER, 1), "optional": false },
            },
        ])
    );

    let secret = app
        .mock
        .get("secrets", &transfer_secret_name(COMPUTER, 1))
        .unwrap();
    assert_eq!(secret["type"], json!("Opaque"));
    assert_eq!(
        secret["metadata"]["labels"],
        json!({
            "neha.worker": "1",
            "neha.role": "transfer",
            "neha.computer": COMPUTER,
            "neha.space_id": SPACE,
        })
    );
    let body = archive_body(COMPUTER, 1);
    assert_eq!(
        secret_bytes(&secret, "url"),
        body["url"].as_str().unwrap().as_bytes()
    );
    assert_eq!(
        secret_bytes(&secret, "headers"),
        br#"{"content-type":"application/gzip","x-amz-server-side-encryption":"aws:kms"}"#
    );
    assert!(
        !String::from_utf8(secret_bytes(&secret, "url"))
            .unwrap()
            .ends_with('\n')
    );

    let (status, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));

    // The same generation is an idempotent 202 and creates nothing new.
    let (status, body) = app
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(3),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert_eq!(app.mock.list("jobs").len(), 1);
    assert_eq!(app.mock.list("secrets").len(), 2);

    // A stale, older generation is a conflict.
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.archive-generation",
        "7",
    );
    assert_eq!(
        app.call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(app.mock.list("jobs").len(), 1);
}

#[tokio::test]
async fn archive_rejects_a_running_pod_a_reset_job_and_an_active_transfer() {
    let running = TestApp::new();
    running
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(
        running
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        running
            .call(
                "POST",
                &worker_uri(COMPUTER, "archive"),
                Some(archive_body(COMPUTER, 1)),
                Some(3),
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT,
        "archive requires a stopped Worker"
    );

    let resetting = TestApp::new();
    resetting
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(
        resetting
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        resetting
            .call(
                "POST",
                &worker_uri(COMPUTER, "archive"),
                Some(archive_body(COMPUTER, 1)),
                Some(3),
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT,
        "an active reset Job blocks archive"
    );

    let busy = TestApp::new();
    busy.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        busy.call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        busy.call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 2)),
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        busy.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT,
        "a reset must not run while an archive Job is active"
    );
    assert_eq!(
        busy.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (_, reset) = busy
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(reset["state"], json!("none"));
    assert_eq!(reset["generation"], json!(0));

    // A terminal transfer Job is cleaned before the next generation starts.
    let old_job_name = transfer_job_name("archive", COMPUTER, 1);
    busy.mock.update_status(
        "jobs",
        &old_job_name,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (status, body) = busy
        .call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 2)),
            Some(4),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 2 }));
    assert!(busy.mock.get("jobs", &old_job_name).is_none());
    assert!(
        busy.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_none()
    );
    assert!(
        busy.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER, 2))
            .is_some()
    );
    assert!(
        busy.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 2))
            .is_some()
    );
    assert_eq!(
        busy.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.archive-generation"],
        json!("2")
    );
}

#[tokio::test]
async fn archive_status_reads_metadata_from_the_transfer_pod_termination_log() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let archive_uri = worker_uri(COMPUTER, "archive");
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "none", "generation": 0 }));

    // Only the mounted Secret may contain a signed part URL. Keep the single
    // PUT in that Secret so the previous Worker image can still run the Job.
    let mut request = archive_body(COMPUTER, 1);
    request["part_size_bytes"] = json!(neha::blob::ARCHIVE_PART_SIZE);
    request["multipart_parts"] =
        json!([{"uri":"https://store.example/object?partNumber=1&sig=private-part"}]);
    app.call("POST", &archive_uri, Some(request.clone()), Some(2), true)
        .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    assert!(!job.to_string().contains("private-part"));
    let secret = app
        .mock
        .get("secrets", &transfer_secret_name(COMPUTER, 1))
        .unwrap();
    let manifest: Value = serde_json::from_slice(&secret_bytes(&secret, "parts.json")).unwrap();
    assert_eq!(manifest["multipart_parts"], request["multipart_parts"]);
    assert_eq!(
        secret_bytes(&secret, "url"),
        request["url"].as_str().unwrap().as_bytes()
    );
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));

    let pod_name = format!("{job_name}-ok");
    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &pod_name,
        "Succeeded",
        0,
        Some(&format!(
            r#"{{"sha256":"{TRANSFER_SHA}","bytes":1234,"parts":1}}"#
        )),
    );
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let cancel = format!("{archive_uri}&generation=1");
    assert_eq!(
        app.call("DELETE", &cancel, None, Some(2), true).await.0,
        StatusCode::CONFLICT,
        "a late wake must leave the completed archive available for verification"
    );
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(
        body,
        json!({
            "state": "complete",
            "generation": 1,
            "sha256": TRANSFER_SHA,
            "bytes": 1234,
            "parts": 1,
        })
    );

    let bad_pod_status = json!({
        "phase": "Succeeded",
        "containerStatuses": [{
            "name": "transfer",
            "image": "worker:test",
            "imageId": "worker:test",
            "ready": true,
            "restartCount": 0,
            "state": { "terminated": { "exitCode": 0, "message": "not-json" } },
        }],
    });
    app.mock.update_status("pods", &pod_name, bad_pod_status);
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));

    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &pod_name,
        "Succeeded",
        0,
        Some(&format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":64}}"#)),
    );
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body["state"], json!("complete"));
    assert_eq!(body["bytes"], json!(64));
    let mut failed_phase = succeeded_status();
    failed_phase["phase"] = json!("Failed");
    app.mock.update_status("pods", &pod_name, failed_phase);
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));

    app.mock
        .update_status("pods", &pod_name, succeeded_status());
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));

    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    app.mock
        .update_status("pods", &pod_name, succeeded_status());
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body["state"], json!("complete"));
    assert_eq!(body["bytes"], json!(64));

    // A Job that disappeared while the PVC still records the generation is failed.
    app.mock.remove("jobs", &job_name);
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
}

fn succeeded_status() -> Value {
    json!({
        "phase": "Succeeded",
        "containerStatuses": [{
            "name": "transfer",
            "image": "worker:test",
            "imageId": "worker:test",
            "ready": true,
            "restartCount": 0,
            "state": {
                "terminated": {
                    "exitCode": 0,
                    "message": format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":64}}"#),
                },
            },
        }],
    })
}

#[tokio::test]
async fn a_failed_archive_leaves_an_intent_that_reconciles_after_the_window() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.fail_next_create("secrets");
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.archive-generation"],
        json!("1")
    );
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.archive-intent"],
        json!("1000:1")
    );
    assert_eq!(pvc["metadata"]["labels"]["neha.has-intent"], json!("1"));
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER, 1))
            .is_none()
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "archive"), None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE,
        "an unresolved archive intent fences mutations within its window"
    );
    clock.store(1_061, Ordering::SeqCst);
    app.reconcile().await;
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.archive-intent")
            .is_none()
    );
    assert!(pvc["metadata"]["labels"].get("neha.has-intent").is_none());
    assert!(
        pvc["metadata"]["labels"].get("neha.transfer").is_none(),
        "an expired, job-less archive intent releases the transfer index label"
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn delete_worker_removes_transfer_artifacts_and_rejects_an_active_transfer_job() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "POST",
        &worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT,
        "delete_worker must refuse to remove the PVC under an active transfer Job"
    );
    assert_eq!(app.mock.list("jobs").len(), 1);
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_some()
    );

    let job_name = transfer_job_name("archive", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    // An unreferenced transfer Secret still carrying the computer label is
    // managed and must be removed with the Worker.
    let mut stale_labels = labels(COMPUTER);
    stale_labels["neha.role"] = json!("transfer");
    app.mock.seed(
        "secrets",
        json!({
            "metadata": {
                "name": transfer_secret_name(COMPUTER, 9),
                "labels": stale_labels,
            },
            "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
        }),
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 9))
            .is_some()
    );
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
}

#[tokio::test]
async fn legacy_worker_pods_and_reset_jobs_keep_their_worker_role_semantics() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    // An N-1 Worker Pod has no role label and still counts as a Worker Pod.
    app.mock.seed(
        "pods",
        json!({
            "metadata": { "name": pod_name(COMPUTER), "labels": labels(COMPUTER) },
            "spec": {
                "containers": [{ "name": "worker", "image": "worker:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                }],
            },
            "status": { "phase": "Running" },
        }),
    );
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT
    );

    // An N-1 reset Job has no role label and is still the reset Job.
    app.mock.remove("pods", &pod_name(COMPUTER));
    let mut job_labels = labels(COMPUTER);
    job_labels["neha.reset-generation"] = json!("1");
    app.mock.seed(
        "jobs",
        json!({
            "metadata": {
                "name": format!("neha-clean-{COMPUTER}-g1"),
                "labels": job_labels,
            },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "cleanup", "image": "worker:test" }],
                        "restartPolicy": "Never",
                        "volumes": [{
                            "name": "workspace",
                            "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                        }],
                    },
                },
            },
            "status": { "active": 1 },
        }),
    );
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.reset-generation",
        "1",
    );
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.reset-state",
        "running",
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "reset"), None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "archive"), None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "none", "generation": 0 }));
}

#[tokio::test]
async fn start_reclaims_a_terminal_archive_job_and_its_secret() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "POST",
        &worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &format!("{job_name}-ok"),
        "Succeeded",
        0,
        Some(&format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":32}}"#)),
    );
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT,
        "a terminal transfer Job must not block starting the Worker"
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
    assert!(app.mock.get("jobs", &job_name).is_none());
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_none()
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]
            .get("neha.transfer")
            .is_none(),
        "reclaiming the terminal archive Job releases the transfer index label"
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "archive"), None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
}

#[tokio::test]
async fn start_reclaims_a_terminal_restore_job_and_releases_the_transfer_label() {
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    app.call(
        "POST",
        &restore_uri,
        Some(restore_body(COMPUTER, 1)),
        Some(1),
        true,
    )
    .await;
    let job_name = transfer_job_name("restore", COMPUTER, 1);
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]["neha.transfer"],
        json!("1")
    );
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT,
        "a terminal restore Job must not block starting the Worker"
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
    assert!(app.mock.get("jobs", &job_name).is_none());
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_none()
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]
            .get("neha.transfer")
            .is_none()
    );
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some()
    );
}

#[tokio::test]
async fn a_failed_restore_blocks_start_and_reset_and_keeps_the_failed_job() {
    // A failed restore Job condition.
    let failed_job = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    assert_eq!(
        failed_job
            .call(
                "POST",
                &restore_uri,
                Some(restore_body(COMPUTER, 1)),
                Some(1),
                true,
            )
            .await
            .0,
        StatusCode::ACCEPTED
    );
    let job_name = transfer_job_name("restore", COMPUTER, 1);
    assert_eq!(
        failed_job
            .mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.restore-state"],
        json!("running")
    );
    failed_job.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    assert_eq!(
        failed_job
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT,
        "start must not mount a failed restore"
    );
    assert!(
        failed_job.mock.get("jobs", &job_name).is_some(),
        "start must keep the failed restore Job"
    );
    assert!(failed_job.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert_eq!(
        failed_job
            .mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.restore-state"],
        json!("failed")
    );
    assert_eq!(
        failed_job
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT,
        "reset must not clear a failed restore in place"
    );
    assert!(failed_job.mock.get("jobs", &job_name).is_some());
    assert!(failed_job.mock.get("pods", &pod_name(COMPUTER)).is_none());

    // A restore Pod reporting an error while its Job is still active.
    let failed_pod = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    failed_pod
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    let job = failed_pod.mock.get("jobs", &job_name).unwrap();
    seed_transfer_child(
        &failed_pod.mock,
        COMPUTER,
        &job,
        &format!("{job_name}-bad"),
        "Succeeded",
        0,
        Some(r#"{"error":"sha256 mismatch"}"#),
    );
    assert_eq!(
        failed_pod
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        failed_pod
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(failed_pod.mock.get("jobs", &job_name).is_some());
    assert!(failed_pod.mock.get("pods", &pod_name(COMPUTER)).is_none());
}

#[tokio::test]
async fn a_completed_restore_stays_complete_across_start_stop_and_repeated_restore() {
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    assert_eq!(
        app.call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let job_name = transfer_job_name("restore", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        app.mock.get("jobs", &job_name).is_none(),
        "the completed restore Job is reclaimed on start"
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("complete")
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_eq!(
        pod["spec"]["containers"][0]["image"],
        json!("worker:restore")
    );
    let pod_uid = pod["metadata"]["uid"].clone();

    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT,
        "a stop and second start keep the completed restore"
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_ne!(pod["metadata"]["uid"], pod_uid, "the Worker restarted");

    // A same-generation restore retry after completion is idempotent and must
    // not rebuild the Job, relabel the PVC, or touch the started Worker.
    let pvc_uid = pvc["metadata"]["uid"].clone();
    let pod_uid = pod["metadata"]["uid"].clone();
    let (status, body) = app
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(5),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(
        app.mock.get("jobs", &job_name).is_none(),
        "a completed restore must not rerun its Job"
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(pvc["metadata"]["uid"], pvc_uid);
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("complete")
    );
    assert!(
        pvc["metadata"]["labels"].get("neha.transfer").is_none(),
        "an idempotent restore must not restore the transfer index label"
    );
    assert_eq!(
        app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["metadata"]["uid"],
        pod_uid,
        "the running Worker is left alone"
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "complete", "generation": 1 }));
}

#[tokio::test]
async fn archive_persists_a_completed_restore_before_reclaiming_its_job() {
    let app = Arc::new(TestApp::new());
    let restore_uri = worker_uri(COMPUTER, "restore");
    assert_eq!(
        app.call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let restore_job = transfer_job_name("restore", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &restore_job,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    // Archive without starting first: reclaiming the completed restore Job
    // must persist its durable state before the Job delete completes.
    let (reached, release) = app.mock.defer_next_delete("jobs", &restore_job);
    let archive_app = Arc::clone(&app);
    let archive = spawn_call(
        archive_app,
        "POST",
        worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(2),
    );
    await_reached(&reached).await;
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("complete"),
        "the completed restore state must be persisted before the Job delete completes"
    );
    app.mock.remove("jobs", &restore_job);
    release.notify_one();
    let (status, body) = archive.await.unwrap();
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(app.mock.get("jobs", &restore_job).is_none());
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("complete"),
        "the completed restore state must be durable before its Job is deleted"
    );
    let archive_job = transfer_job_name("archive", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &archive_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT,
        "start must not turn the completed restore into a failure"
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(5), true)
            .await
            .0,
        StatusCode::ACCEPTED,
        "reset must not turn the completed restore into a failure"
    );
}

#[tokio::test]
async fn archive_rejects_a_failed_restore_and_keeps_its_failed_job() {
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    assert_eq!(
        app.call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let restore_job = transfer_job_name("restore", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &restore_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (status, body) = app
        .call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("the last restore failed; delete and restore again")
    );
    assert!(app.mock.get("jobs", &restore_job).is_some());
    assert_eq!(app.mock.list("jobs").len(), 1);
    assert!(app.mock.list("pods").is_empty());
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("failed")
    );
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.archive-generation")
            .is_none()
    );
}

#[tokio::test]
async fn archive_persists_a_completed_reset_before_reclaiming_its_job() {
    let app = Arc::new(TestApp::new());
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(2), true)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    let reset_job = app.mock.list("jobs")[0]["metadata"]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    app.mock.update_status(
        "jobs",
        &reset_job,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let (reached, release) = app.mock.defer_next_delete("jobs", &reset_job);
    let archive_app = Arc::clone(&app);
    let archive = spawn_call(
        archive_app,
        "POST",
        worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(3),
    );
    await_reached(&reached).await;
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.reset-state"],
        json!("complete"),
        "the completed reset state must be persisted before the Job delete completes"
    );
    app.mock.remove("jobs", &reset_job);
    release.notify_one();
    let (status, body) = archive.await.unwrap();
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(app.mock.get("jobs", &reset_job).is_none());
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.reset-state"],
        json!("complete"),
        "the completed reset state must be durable before its Job is deleted"
    );
    let archive_job = transfer_job_name("archive", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &archive_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT,
        "start must not turn the completed reset into a failure"
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(5), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let (status, body) = app
        .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(6), true)
        .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "reset must not turn the completed reset into a failure"
    );
    assert_eq!(body, json!({ "generation": 2 }));
}

#[tokio::test]
async fn a_legacy_restored_pvc_without_restore_state_still_starts() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.restore-generation",
        "1",
    );
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.image",
        "worker:restore",
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]
            .get("neha.restore-state")
            .is_none()
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT,
        "a pre-upgrade restored PVC with no Job, intent, or restore-state must start"
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("complete")
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_eq!(
        pod["spec"]["containers"][0]["image"],
        json!("worker:restore")
    );
}

#[tokio::test]
async fn an_expired_legacy_restore_intent_fails_closed_before_it_is_cleared() {
    let clock = Arc::new(AtomicI64::new(1_000));

    // start and reset settle the expired restore intent as failed instead of
    // treating the PVC as already restored.
    let app = legacy_worker_app(&clock, "939:1").await;
    assert!(pvc_annotations(&app).get("neha.restore-state").is_none());
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::CONFLICT,
        "an expired legacy restore intent must block start"
    );
    assert_eq!(
        pvc_annotations(&app)["neha.restore-state"],
        json!("failed"),
        "the interrupted restore must be recorded as failed, never complete"
    );
    assert!(
        pvc_annotations(&app).get("neha.restore-intent").is_none(),
        "the settled restore intent is cleared after its failure is durable"
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "reset"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert!(app.mock.list("jobs").is_empty());
    assert_eq!(pvc_annotations(&app)["neha.restore-state"], json!("failed"));

    // Deleting the failed Worker and restoring a new generation recovers.
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    let (status, body) = app
        .call(
            "POST",
            &worker_uri(COMPUTER, "restore"),
            Some(restore_body(COMPUTER, 2)),
            Some(5),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 2 }));
    let annotations = pvc_annotations(&app);
    assert_eq!(annotations["neha.restore-generation"], json!("2"));
    assert_eq!(annotations["neha.restore-state"], json!("running"));
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("restore", COMPUTER, 2))
            .is_some()
    );

    // stop also records the interrupted restore before clearing the intent,
    // so a later start or reset still fails closed.
    let stopped = legacy_worker_app(&clock, "939:1").await;
    assert_eq!(
        stopped
            .call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        pvc_annotations(&stopped)["neha.restore-state"],
        json!("failed")
    );
    assert!(
        pvc_annotations(&stopped)
            .get("neha.restore-intent")
            .is_none()
    );
    assert_start_and_reset_blocked(&stopped, 3, 4).await;
    assert!(stopped.mock.list("jobs").is_empty());

    // An in-window legacy restore intent still repairs through POST /restore.
    let repair = legacy_worker_app(&clock, "980:1").await;
    let (status, body) = repair
        .call(
            "POST",
            &worker_uri(COMPUTER, "restore"),
            Some(restore_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(
        repair
            .mock
            .get("jobs", &transfer_job_name("restore", COMPUTER, 1))
            .is_some()
    );
    assert_eq!(
        pvc_annotations(&repair)["neha.restore-state"],
        json!("running"),
        "a repaired legacy restore records running before its Job can be lost"
    );
    assert!(
        pvc_annotations(&repair)
            .get("neha.restore-intent")
            .is_none()
    );
    let (_, body) = repair
        .call("GET", &worker_uri(COMPUTER, "restore"), None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));
    repair
        .mock
        .remove("jobs", &transfer_job_name("restore", COMPUTER, 1));
    assert_eq!(
        repair
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::CONFLICT,
        "losing the repaired restore Job must not let start mount the PVC"
    );
    assert!(repair.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert_eq!(
        repair
            .call("POST", &worker_uri(COMPUTER, "reset"), None, Some(4), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(repair.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert_eq!(
        pvc_annotations(&repair)["neha.restore-state"],
        json!("failed")
    );

    // A terminal failed restore Job with an expired intent records failed
    // when stop clears the intent, and losing the Job later still fails closed.
    let failed_status =
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] });
    let (terminal_failed, job_name) =
        restore_app_with_legacy_intent(&clock, Some(failed_status), "939:1").await;
    assert_eq!(
        terminal_failed
            .call("POST", &worker_uri(COMPUTER, "stop"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        pvc_annotations(&terminal_failed)["neha.restore-state"],
        json!("failed"),
        "a terminal failed restore Job records failed before stop clears the intent"
    );
    assert!(
        pvc_annotations(&terminal_failed)
            .get("neha.restore-intent")
            .is_none()
    );
    assert!(terminal_failed.mock.get("jobs", &job_name).is_some());
    terminal_failed.mock.remove("jobs", &job_name);
    assert_start_and_reset_blocked(&terminal_failed, 3, 4).await;
}

#[tokio::test]
async fn background_intent_reconciliation_settles_only_expired_interrupted_restores() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let failed_status =
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] });
    let complete_status =
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] });

    // Legacy PVC with no restore-state, no Job, and an expired restore intent:
    // background reconciliation records failed before clearing the intent, so
    // start and reset still fail closed.
    let app = legacy_worker_app(&clock, "939:1").await;
    app.reconcile().await;
    assert_eq!(
        pvc_annotations(&app)["neha.restore-state"],
        json!("failed"),
        "background reconciliation must record the interrupted restore as failed"
    );
    assert!(pvc_annotations(&app).get("neha.restore-intent").is_none());
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]
            .get("neha.has-intent")
            .is_none()
    );
    assert_start_and_reset_blocked(&app, 2, 3).await;
    assert!(app.mock.list("jobs").is_empty());

    // A legacy PVC with an active restore Job records running when background
    // reconciliation clears its expired intent; losing the Job later fails
    // closed.
    let (active, job_name) = restore_app_with_legacy_intent(&clock, None, "939:1").await;
    active.reconcile().await;
    assert_eq!(
        pvc_annotations(&active)["neha.restore-state"],
        json!("running"),
        "an active restore Job writes running for a legacy PVC"
    );
    assert!(
        pvc_annotations(&active)
            .get("neha.restore-intent")
            .is_none()
    );
    assert!(active.mock.get("jobs", &job_name).is_some());
    active.mock.remove("jobs", &job_name);
    assert_start_and_reset_blocked(&active, 2, 3).await;
    assert_eq!(
        pvc_annotations(&active)["neha.restore-state"],
        json!("failed")
    );

    // A legacy PVC with a terminal failed restore Job records failed when
    // background reconciliation clears its expired intent.
    let (failed, job_name) =
        restore_app_with_legacy_intent(&clock, Some(failed_status), "939:1").await;
    failed.reconcile().await;
    assert_eq!(
        pvc_annotations(&failed)["neha.restore-state"],
        json!("failed"),
        "a terminal failed restore Job writes failed for a legacy PVC"
    );
    assert!(
        pvc_annotations(&failed)
            .get("neha.restore-intent")
            .is_none()
    );
    assert!(failed.mock.get("jobs", &job_name).is_some());
    failed.mock.remove("jobs", &job_name);
    assert_start_and_reset_blocked(&failed, 2, 3).await;

    // A legacy PVC with a terminal completed restore Job records complete when
    // background reconciliation clears its expired intent; start then
    // reclaims the Job and starts the Worker.
    let (completed, job_name) =
        restore_app_with_legacy_intent(&clock, Some(complete_status), "939:1").await;
    completed.reconcile().await;
    assert_eq!(
        pvc_annotations(&completed)["neha.restore-state"],
        json!("complete"),
        "a completed restore Job writes complete for a legacy PVC"
    );
    assert!(
        pvc_annotations(&completed)
            .get("neha.restore-intent")
            .is_none()
    );
    assert!(completed.mock.get("jobs", &job_name).is_some());
    assert_eq!(
        completed
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(completed.mock.get("jobs", &job_name).is_none());
    assert_eq!(
        pvc_annotations(&completed)["neha.restore-state"],
        json!("complete")
    );
    assert!(completed.mock.get("pods", &pod_name(COMPUTER)).is_some());

    // A recorded complete restore keeps its state when a stale expired intent
    // is cleared.
    set_restore_intent(&completed.mock, COMPUTER, "939:1");
    completed.reconcile().await;
    assert_eq!(
        pvc_annotations(&completed)["neha.restore-state"],
        json!("complete")
    );
    assert!(
        pvc_annotations(&completed)
            .get("neha.restore-intent")
            .is_none()
    );
    assert!(
        completed
            .mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]
            .get("neha.has-intent")
            .is_none()
    );

    // An in-window legacy restore intent is left alone and still repairs
    // through POST /restore.
    let in_window = legacy_worker_app(&clock, "980:1").await;
    in_window.reconcile().await;
    let annotations = pvc_annotations(&in_window);
    assert_eq!(annotations["neha.restore-intent"], json!("980:1"));
    assert!(annotations.get("neha.restore-state").is_none());
    assert_eq!(
        in_window
            .mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]["neha.has-intent"],
        json!("1"),
        "an in-window intent keeps its label and is not cleared"
    );
    let (status, body) = in_window
        .call(
            "POST",
            &worker_uri(COMPUTER, "restore"),
            Some(restore_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert_eq!(
        pvc_annotations(&in_window)["neha.restore-state"],
        json!("running"),
        "the repaired legacy restore records running before its Job can be lost"
    );
    assert!(
        pvc_annotations(&in_window)
            .get("neha.restore-intent")
            .is_none()
    );
}

#[tokio::test]
async fn a_newer_restore_intent_survives_expired_intent_settlement() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = Arc::new(TestApp::with_clock(Arc::clone(&clock)));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    seed_legacy_restore_intent(&app.mock, COMPUTER, "939:1");
    let (reached, release) = app
        .mock
        .pause_before_patch("persistentvolumeclaims", &pvc_name(COMPUTER));
    let start = spawn_call(
        Arc::clone(&app),
        "POST",
        worker_uri(COMPUTER, "start"),
        None,
        Some(1),
    );
    await_reached(&reached).await;
    // Another writer replaces the expired intent while the restore-state CAS
    // is in flight, so the CAS must retry against the newer PVC.
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.restore-intent",
        "999:1",
    );
    release.notify_one();
    let (status, _) = start.await.expect("start task");
    assert_eq!(status, StatusCode::CONFLICT);
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("failed")
    );
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-intent"],
        json!("999:1"),
        "clearing the expired intent must not erase a newer concurrent intent"
    );
    assert_eq!(pvc["metadata"]["labels"]["neha.has-intent"], json!("1"));
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
}

#[tokio::test]
async fn reconciliation_cleans_transfer_secrets_and_orphaned_transfer_resources() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "POST",
        &worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    // An active transfer with its matching PVC keeps its Job and Secret.
    app.reconcile().await;
    assert!(app.mock.get("jobs", &job_name).is_some());
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_some()
    );

    let job = app.mock.get("jobs", &job_name).unwrap();
    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &format!("{job_name}-ok"),
        "Succeeded",
        0,
        Some(&format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":32}}"#)),
    );
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    // A terminal Job keeps its Pod metadata for GET but loses its Secret.
    app.reconcile().await;
    assert!(app.mock.get("jobs", &job_name).is_some());
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_none()
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "archive"), None, None, true)
        .await;
    assert_eq!(body["state"], json!("complete"));
    assert_eq!(body["bytes"], json!(32));

    // Orphaned archive and restore Jobs and Secrets lose their PVC.
    for (computer, kind) in [(COMPUTER_2, "archive"), (COMPUTER_3, "restore")] {
        let mut job_labels = labels_in(SPACE, computer);
        job_labels["neha.role"] = json!("transfer");
        job_labels[format!("neha.{kind}-generation")] = json!("1");
        app.mock.seed(
            "jobs",
            json!({
                "metadata": {
                    "name": transfer_job_name(kind, computer, 1),
                    "labels": job_labels,
                },
                "spec": {
                    "template": {
                        "spec": {
                            "containers": [{ "name": "transfer", "image": "worker:test" }],
                            "restartPolicy": "Never",
                            "volumes": [{
                                "name": "workspace",
                                "persistentVolumeClaim": { "claimName": pvc_name(computer) },
                            }],
                        },
                    },
                },
            }),
        );
        let mut secret_labels = labels_in(SPACE, computer);
        secret_labels["neha.role"] = json!("transfer");
        app.mock.seed(
            "secrets",
            json!({
                "metadata": {
                    "name": transfer_secret_name(computer, 1),
                    "labels": secret_labels,
                },
                "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
            }),
        );
    }
    // A foreign Job that only wears the transfer labels is preserved.
    let mut foreign_labels = labels_in(SPACE, COMPUTER_4);
    foreign_labels["neha.role"] = json!("transfer");
    app.mock.seed(
        "jobs",
        json!({
            "metadata": { "name": "business-job", "labels": foreign_labels },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "other", "image": "other:test" }],
                        "restartPolicy": "Never",
                    },
                },
            },
        }),
    );
    app.reconcile().await;
    for (computer, kind) in [(COMPUTER_2, "archive"), (COMPUTER_3, "restore")] {
        assert!(
            app.mock
                .get("jobs", &transfer_job_name(kind, computer, 1))
                .is_none(),
            "orphaned {kind} Job survived reconciliation"
        );
        assert!(
            app.mock
                .get("secrets", &transfer_secret_name(computer, 1))
                .is_none(),
            "orphaned {kind} Secret survived reconciliation"
        );
    }
    assert!(app.mock.get("jobs", "business-job").is_some());
}

#[tokio::test]
async fn reconciliation_removes_a_stale_transfer_generation_for_an_existing_pvc() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "POST",
        &worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    let old_job = transfer_job_name("archive", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &old_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    app.mock.update_annotation(
        "persistentvolumeclaims",
        &pvc_name(COMPUTER),
        "neha.archive-generation",
        "2",
    );
    let mut stale_secret_labels = labels(COMPUTER);
    stale_secret_labels["neha.role"] = json!("transfer");
    app.mock.seed(
        "secrets",
        json!({
            "metadata": {
                "name": transfer_secret_name(COMPUTER, 9),
                "labels": stale_secret_labels,
                "creationTimestamp": "2000-01-01T00:00:00Z",
            },
            "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
        }),
    );
    app.reconcile().await;
    assert!(app.mock.get("jobs", &old_job).is_none());
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_none()
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 9))
            .is_none()
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]
            .get("neha.transfer")
            .is_none(),
        "an idle PVC loses the transfer index label after stale cleanup"
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
}

#[tokio::test]
async fn reconciliation_cleans_a_cancelled_archive_job_and_preserves_its_evidence() {
    let app = TestApp::new();
    for computer in [COMPUTER, COMPUTER_2, COMPUTER_3, COMPUTER_4] {
        assert_eq!(
            app.create_worker(computer, None, 1).await,
            StatusCode::CREATED
        );
    }
    for (computer, generation) in [
        (COMPUTER, 1),
        (COMPUTER_2, 1),
        (COMPUTER_3, 1),
        (COMPUTER_4, 2),
    ] {
        assert_eq!(
            app.call(
                "POST",
                &worker_uri(computer, "archive"),
                Some(archive_body(computer, generation)),
                Some(2),
                true,
            )
            .await
            .0,
            StatusCode::ACCEPTED
        );
    }
    let cancel_generation_one = |computer: &str| {
        app.mock.update_annotation(
            "persistentvolumeclaims",
            &pvc_name(computer),
            "neha.cancelled-archive-generation",
            "1",
        );
    };
    // A delayed archive Job for the cancelled generation.
    cancel_generation_one(COMPUTER);
    // A completed Job of the cancelled generation keeps its evidence.
    app.mock.update_status(
        "jobs",
        &transfer_job_name("archive", COMPUTER_2, 1),
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    cancel_generation_one(COMPUTER_2);
    // A foreign-owned Job that shares the generation is preserved.
    let mut foreign_labels = labels_in(SPACE_2, COMPUTER_3);
    foreign_labels["neha.role"] = json!("transfer");
    foreign_labels["neha.archive-generation"] = json!("1");
    app.mock.update_labels(
        "jobs",
        &transfer_job_name("archive", COMPUTER_3, 1),
        foreign_labels,
    );
    cancel_generation_one(COMPUTER_3);
    // The recorded generation is newer than the cancelled one.
    cancel_generation_one(COMPUTER_4);

    app.reconcile().await;

    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER, 1))
            .is_none()
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_none()
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER_2, 1))
            .is_some(),
        "a completed archive Job stays as transfer evidence"
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER_2, 1))
            .is_none()
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER_3, 1))
            .is_some(),
        "a foreign-owned archive Job is preserved"
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("archive", COMPUTER_4, 2))
            .is_some(),
        "the current archive generation is preserved"
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER_4, 2))
            .is_some()
    );
}

#[tokio::test]
async fn space_purge_removes_transfer_jobs_secrets_and_child_pods() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "POST",
        &worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &format!("{job_name}-ok"),
        "Succeeded",
        0,
        Some(&format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":32}}"#)),
    );
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    assert!(app.mock.list("pods").is_empty());
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert_eq!(
        app.mock.get("configmaps", &config_map_name()).unwrap()["data"]["neha.purged"],
        json!("true")
    );
}

#[tokio::test]
async fn restore_creates_a_fresh_pvc_worker_secret_and_transfer_job() {
    let app = TestApp::with_storage("20Gi", "neha-rwo");
    let restore_uri = worker_uri(COMPUTER, "restore");
    assert_eq!(
        app.call("GET", &restore_uri, None, None, true).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, body) = app
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));

    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["labels"],
        json!({
            "neha.worker": "1",
            "neha.transfer": "1",
            "neha.computer": COMPUTER,
            "neha.space_id": SPACE,
        })
    );
    assert_eq!(pvc["metadata"]["annotations"]["neha.epoch"], json!("1"));
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.image"],
        json!("worker:restore")
    );
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.public-host"],
        json!("work.neha.test")
    );
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-generation"],
        json!("1")
    );
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.restore-intent")
            .is_none()
    );
    assert!(pvc["metadata"]["labels"].get("neha.has-intent").is_none());
    assert_eq!(pvc["spec"]["accessModes"], json!(["ReadWriteOnce"]));
    assert_eq!(pvc["spec"]["volumeMode"], json!("Filesystem"));
    assert_eq!(pvc["spec"]["storageClassName"], json!("neha-rwo"));
    assert_eq!(
        pvc["spec"]["resources"]["requests"]["storage"],
        json!("20Gi")
    );

    let token_secret = app
        .mock
        .get("secrets", &format!("neha-tok-{COMPUTER}"))
        .unwrap();
    assert_eq!(secret_bytes(&token_secret, "token"), b"restored-token");
    assert_eq!(
        token_secret["metadata"]["labels"],
        json!({
            "neha.worker": "1",
            "neha.role": "worker",
            "neha.computer": COMPUTER,
            "neha.space_id": SPACE,
        })
    );

    let xfer_secret = app
        .mock
        .get("secrets", &transfer_secret_name(COMPUTER, 1))
        .unwrap();
    let restore = restore_body(COMPUTER, 1);
    assert_eq!(
        xfer_secret["metadata"]["labels"],
        json!({
            "neha.worker": "1",
            "neha.role": "transfer",
            "neha.computer": COMPUTER,
            "neha.space_id": SPACE,
        })
    );
    assert_eq!(
        secret_bytes(&xfer_secret, "url"),
        restore["download_url"].as_str().unwrap().as_bytes()
    );
    assert_eq!(
        secret_bytes(&xfer_secret, "headers"),
        br#"{"x-amz-server-side-encryption":"aws:kms"}"#
    );

    let job_name = transfer_job_name("restore", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    assert_eq!(
        job["metadata"]["labels"],
        json!({
            "neha.worker": "1",
            "neha.role": "transfer",
            "neha.computer": COMPUTER,
            "neha.space_id": SPACE,
            "neha.restore-generation": "1",
        })
    );
    assert_eq!(job["spec"]["backoffLimit"], json!(0));
    assert_eq!(
        job["spec"]["activeDeadlineSeconds"],
        json!(300),
        "restore aligns with Space's five-minute RESTORE_TIMEOUT"
    );
    assert_eq!(job["spec"]["ttlSecondsAfterFinished"], Value::Null);
    let pod_template = &job["spec"]["template"]["spec"];
    assert_eq!(pod_template["automountServiceAccountToken"], json!(false));
    assert_eq!(pod_template["runtimeClassName"], json!("kata"));
    assert_eq!(
        pod_template["securityContext"]["fsGroupChangePolicy"],
        json!("OnRootMismatch"),
        "a restore transfer Job must not recursively chown an unchanged Workspace"
    );
    let container = &pod_template["containers"][0];
    assert_eq!(container["image"], json!("worker:restore"));
    assert_eq!(
        container["command"],
        json!(["/usr/local/bin/neha-worker", "--internal-archive-unpack"])
    );
    assert_eq!(
        container["env"],
        json!([
            { "name": "NEHA_XFER_DIR", "value": "/run/neha-xfer" },
            { "name": "NEHA_XFER_SHA256", "value": TRANSFER_SHA },
        ])
    );
    assert_eq!(
        container["volumeMounts"],
        json!([
            { "name": "workspace", "mountPath": "/workspace", "readOnly": false },
            { "name": "xfer", "mountPath": "/run/neha-xfer", "readOnly": true },
        ])
    );
    assert_eq!(
        container["securityContext"]["readOnlyRootFilesystem"],
        json!(true)
    );
    assert_eq!(
        container["resources"],
        json!({
            "requests": { "cpu": "100m", "memory": "128Mi", "ephemeral-storage": "128Mi" },
            "limits": { "cpu": "1", "memory": "1Gi", "ephemeral-storage": "1Gi" },
        })
    );
    assert_eq!(
        pod_template["volumes"],
        json!([
            {
                "name": "workspace",
                "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER), "readOnly": false },
            },
            {
                "name": "xfer",
                "secret": { "secretName": transfer_secret_name(COMPUTER, 1), "optional": false },
            },
        ])
    );

    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "complete", "generation": 1 }));

    // The restored Worker can start directly from the restored PVC and token.
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_eq!(
        pod["spec"]["containers"][0]["image"],
        json!("worker:restore")
    );
}

#[tokio::test]
async fn restore_rejects_conflicts_and_invalid_requests() {
    let existing_pvc = TestApp::new();
    existing_pvc
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(
        existing_pvc
            .call(
                "POST",
                &worker_uri(COMPUTER, "restore"),
                Some(restore_body(COMPUTER, 1)),
                Some(2),
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT,
        "restore must never overwrite an existing PVC"
    );
    assert!(
        existing_pvc
            .mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]
            .get("neha.restore-generation")
            .is_none()
    );

    let running_pod = TestApp::new();
    running_pod.mock.seed(
        "pods",
        json!({
            "metadata": { "name": pod_name(COMPUTER), "labels": labels(COMPUTER) },
            "spec": {
                "containers": [{ "name": "worker", "image": "worker:test" }],
                "restartPolicy": "Never",
                "volumes": [{
                    "name": "workspace",
                    "persistentVolumeClaim": { "claimName": pvc_name(COMPUTER) },
                }],
            },
            "status": { "phase": "Running" },
        }),
    );
    assert_eq!(
        running_pod
            .call(
                "POST",
                &worker_uri(COMPUTER, "restore"),
                Some(restore_body(COMPUTER, 1)),
                Some(2),
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT,
        "restore must not build a PVC under a running Worker Pod"
    );

    let existing_job = TestApp::new();
    let mut job_labels = labels(COMPUTER);
    job_labels["neha.reset-generation"] = json!("1");
    existing_job.mock.seed(
        "jobs",
        json!({
            "metadata": {
                "name": format!("neha-clean-{COMPUTER}-g1"),
                "labels": job_labels,
            },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "cleanup", "image": "worker:test" }],
                        "restartPolicy": "Never",
                    },
                },
            },
        }),
    );
    assert_eq!(
        existing_job
            .call(
                "POST",
                &worker_uri(COMPUTER, "restore"),
                Some(restore_body(COMPUTER, 1)),
                Some(2),
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(existing_job.mock.list("persistentvolumeclaims").is_empty());

    let invalid = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    assert_eq!(
        invalid
            .call(
                "POST",
                &restore_uri,
                Some(restore_body(COMPUTER, 1)),
                Some(2),
                false,
            )
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        invalid
            .call(
                "POST",
                &restore_uri,
                Some(restore_body(COMPUTER, 1)),
                None,
                true,
            )
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    let mut wrong_workspace = restore_body(COMPUTER, 1);
    wrong_workspace["workspace"] = json!(format!("workspaces/{COMPUTER}"));
    let mut empty_token = restore_body(COMPUTER, 1);
    empty_token["token"] = json!("");
    let mut bad_image = restore_body(COMPUTER, 1);
    bad_image["image"] = json!("bad image");
    let mut zero_generation = restore_body(COMPUTER, 1);
    zero_generation["generation"] = json!(0);
    let mut bad_url = restore_body(COMPUTER, 1);
    bad_url["download_url"] = json!("ftp://s3.neha.test/archive");
    let mut bad_headers = restore_body(COMPUTER, 1);
    bad_headers["download_headers"] = json!({ "x-sig": "a\nb" });
    let mut bad_headers_non_ascii = restore_body(COMPUTER, 1);
    bad_headers_non_ascii["download_headers"] = json!({ "x-sig": "caf\u{e9}" });
    let mut bad_sha = restore_body(COMPUTER, 1);
    bad_sha["sha256"] = json!("abc");
    for body in [
        wrong_workspace,
        empty_token,
        bad_image,
        zero_generation,
        bad_url,
        bad_headers,
        bad_headers_non_ascii,
        bad_sha,
    ] {
        assert_eq!(
            invalid
                .call("POST", &restore_uri, Some(body.clone()), Some(2), true)
                .await
                .0,
            StatusCode::BAD_REQUEST,
            "{body}"
        );
    }
    assert_eq!(
        invalid
            .call(
                "POST",
                &format!("/v1/workers/{COMPUTER}/restore?space_id={SPACE_2}"),
                Some(restore_body(COMPUTER, 1)),
                Some(2),
                true,
            )
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert!(invalid.mock.list("persistentvolumeclaims").is_empty());
    assert!(invalid.mock.list("jobs").is_empty());
    assert!(invalid.mock.list("secrets").is_empty());
}

#[tokio::test]
async fn restore_same_generation_is_idempotent_and_a_different_generation_conflicts() {
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    let (status, body) = app
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    let pvc_uid = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap()["metadata"]["uid"]
        .clone();
    let job_uid = app
        .mock
        .get("jobs", &transfer_job_name("restore", COMPUTER, 1))
        .unwrap()["metadata"]["uid"]
        .clone();
    let (status, body) = app
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert_eq!(app.mock.list("persistentvolumeclaims").len(), 1);
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["uid"],
        pvc_uid
    );
    assert_eq!(app.mock.list("jobs").len(), 1);
    assert_eq!(
        app.mock
            .get("jobs", &transfer_job_name("restore", COMPUTER, 1))
            .unwrap()["metadata"]["uid"],
        job_uid
    );
    assert_eq!(app.mock.list("secrets").len(), 2);

    assert_eq!(
        app.call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 2)),
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::CONFLICT,
        "a different generation cannot replace a recorded restore generation"
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("restore", COMPUTER, 2))
            .is_none()
    );

    // A fresh PVC with no restore record reports none and generation zero.
    let fresh = TestApp::new();
    fresh
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    let (_, body) = fresh.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "none", "generation": 0 }));
}

#[tokio::test]
async fn restore_status_reports_failed_from_job_or_pod_errors() {
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    app.call(
        "POST",
        &restore_uri,
        Some(restore_body(COMPUTER, 1)),
        Some(1),
        true,
    )
    .await;
    let job_name = transfer_job_name("restore", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    let pod_name = format!("{job_name}-bad");
    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &pod_name,
        "Succeeded",
        0,
        Some(r#"{"error":"sha256 mismatch"}"#),
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));

    app.mock.update_status(
        "pods",
        &pod_name,
        json!({
            "phase": "Failed",
            "containerStatuses": [{
                "name": "transfer",
                "image": "worker:test",
                "imageId": "worker:test",
                "ready": false,
                "restartCount": 0,
                "state": { "terminated": { "exitCode": 1 } },
            }],
        }),
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));

    app.mock.remove("pods", &pod_name);
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "complete", "generation": 1 }));

    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));

    app.mock.remove("jobs", &job_name);
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
}

#[tokio::test]
async fn a_failed_restore_is_reclaimed_and_retried_with_the_next_generation() {
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    assert_eq!(
        app.call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let first_job = transfer_job_name("restore", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &first_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER}?space_id={SPACE}"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    let (status, body) = app
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 2)),
            Some(3),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 2 }));
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.restore-generation"],
        json!("2")
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("restore", COMPUTER, 2))
            .is_some()
    );
    assert!(app.mock.get("jobs", &first_job).is_none());
}

#[tokio::test]
async fn an_archive_job_without_pod_metadata_is_failed() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let archive_uri = worker_uri(COMPUTER, "archive");
    app.call(
        "POST",
        &archive_uri,
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(
        body,
        json!({ "state": "failed", "generation": 1 }),
        "a completed archive Job without a Pod termination message has no trustworthy metadata"
    );
}

#[tokio::test]
async fn reconcile_purged_space_removes_transfer_resources() {
    let clock = Arc::new(AtomicI64::new(1_000));
    let app = TestApp::with_clock(Arc::clone(&clock));
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    app.call(
        "POST",
        &worker_uri(COMPUTER, "archive"),
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &format!("{job_name}-ok"),
        "Succeeded",
        0,
        Some(&format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":32}}"#)),
    );
    // Purging the Space leaves a tombstone the periodic pass selects, and the
    // pass cleans the Space's transfer artifacts.
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    app.reconcile().await;
    assert!(app.mock.list("jobs").is_empty());
    assert!(app.mock.list("secrets").is_empty());
    assert!(app.mock.list("pods").is_empty());
    assert!(app.mock.list("persistentvolumeclaims").is_empty());
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(
        tombstone["metadata"]["labels"]["neha.purge-pending"],
        json!("1"),
        "the purge leaves a tombstone the periodic pass selects"
    );
    clock.store(2_000, Ordering::SeqCst);
    app.reconcile().await;
    let tombstone = app.mock.get("configmaps", &config_map_name()).unwrap();
    assert_eq!(tombstone["data"]["neha.purged-cleaned"], json!("true"));
}

#[tokio::test]
async fn transfer_endpoints_accept_space_id_from_body_or_query() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let archive_without_query = format!("/v1/workers/{COMPUTER}/archive");
    assert_eq!(
        app.call("GET", &archive_without_query, None, None, true)
            .await
            .0,
        StatusCode::BAD_REQUEST,
        "a hosted Worker needs its Space to resolve ownership"
    );
    let (status, body) = app
        .call(
            "POST",
            &archive_without_query,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    let mut query_only = archive_body(COMPUTER, 1);
    query_only.as_object_mut().unwrap().remove("space_id");
    let (status, body) = app
        .call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(query_only),
            Some(3),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert_eq!(app.mock.list("jobs").len(), 1);

    let restore = TestApp::new();
    let mut query_only = restore_body(COMPUTER, 1);
    query_only.as_object_mut().unwrap().remove("space_id");
    let (status, body) = restore
        .call(
            "POST",
            &worker_uri(COMPUTER, "restore"),
            Some(query_only),
            Some(1),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert_eq!(
        restore
            .call(
                "GET",
                &format!("/v1/workers/{COMPUTER}/restore?space_id={SPACE_2}"),
                None,
                None,
                true,
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn archive_uses_the_current_worker_image_not_the_stale_pvc_image() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, Some("worker:legacy"))),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.image"],
        json!("worker:legacy")
    );
    let (status, body) = app
        .call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    assert_eq!(
        job["spec"]["template"]["spec"]["containers"][0]["image"],
        json!("worker:test"),
        "the archive Job must carry the transfer subcommand from the current Worker image"
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.image"],
        json!("worker:legacy"),
        "archiving must not rewrite the PVC image annotation"
    );

    // Worker start semantics are unchanged: the next cold start still uses
    // the PVC's recorded image.
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let pod = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_eq!(
        pod["spec"]["containers"][0]["image"],
        json!("worker:legacy")
    );
}

#[tokio::test]
async fn reconciliation_transfer_cleanup_uses_a_constant_number_of_list_requests() {
    let app = TestApp::new();
    for index in 0..50_u32 {
        let computer = computer_id(500 + index);
        app.mock.seed(
            "persistentvolumeclaims",
            json!({
                "metadata": {
                    "name": pvc_name(&computer),
                    "labels": labels_in(SPACE, &computer),
                },
                "spec": {
                    "accessModes": ["ReadWriteOnce"],
                    "resources": { "requests": { "storage": "1Gi" } },
                },
            }),
        );
    }
    for index in 0..10_u32 {
        let computer = computer_id(200 + index);
        let job_name = transfer_job_name("archive", &computer, 1);
        let secret_name = transfer_secret_name(&computer, 1);
        if index < 8 {
            let mut pvc_labels = labels_in(SPACE, &computer);
            pvc_labels["neha.transfer"] = json!("1");
            app.mock.seed(
                "persistentvolumeclaims",
                json!({
                    "metadata": {
                        "name": pvc_name(&computer),
                        "labels": pvc_labels,
                        "annotations": { "neha.archive-generation": "1" },
                    },
                    "spec": {
                        "accessModes": ["ReadWriteOnce"],
                        "resources": { "requests": { "storage": "1Gi" } },
                    },
                }),
            );
        }
        let mut job_labels = labels_in(SPACE, &computer);
        job_labels["neha.role"] = json!("transfer");
        job_labels["neha.archive-generation"] = json!("1");
        let status = if index < 5 {
            json!({})
        } else if index < 8 {
            json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] })
        } else {
            json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] })
        };
        app.mock.seed(
            "jobs",
            json!({
                "metadata": { "name": job_name, "labels": job_labels.clone() },
                "spec": {
                    "template": {
                        "metadata": { "labels": job_labels },
                        "spec": {
                            "containers": [{ "name": "transfer", "image": "worker:test" }],
                            "restartPolicy": "Never",
                            "volumes": [{
                                "name": "workspace",
                                "persistentVolumeClaim": { "claimName": pvc_name(&computer) },
                            }],
                        },
                    },
                },
                "status": status,
            }),
        );
        let mut secret_labels = labels_in(SPACE, &computer);
        secret_labels["neha.role"] = json!("transfer");
        app.mock.seed(
            "secrets",
            json!({
                "metadata": { "name": secret_name, "labels": secret_labels },
                "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
            }),
        );
    }
    let orphan = computer_id(300);
    let mut orphan_labels = labels_in(SPACE, &orphan);
    orphan_labels["neha.role"] = json!("transfer");
    app.mock.seed(
        "secrets",
        json!({
            "metadata": {
                "name": transfer_secret_name(&orphan, 1),
                "labels": orphan_labels,
                "creationTimestamp": "2000-01-01T00:00:00Z",
            },
            "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
        }),
    );

    app.mock.clear_requests();
    app.reconcile().await;

    for index in 0..10_u32 {
        let computer = computer_id(200 + index);
        assert_eq!(
            app.mock
                .get("jobs", &transfer_job_name("archive", &computer, 1))
                .is_some(),
            index < 8,
            "Job {index} retention"
        );
        assert_eq!(
            app.mock
                .get("secrets", &transfer_secret_name(&computer, 1))
                .is_some(),
            index < 5,
            "Secret {index} retention"
        );
        assert_eq!(
            app.mock
                .get("persistentvolumeclaims", &pvc_name(&computer))
                .is_some(),
            index < 8,
            "PVC {index} retention"
        );
        if index < 8 {
            assert_eq!(
                app.mock
                    .get("persistentvolumeclaims", &pvc_name(&computer))
                    .unwrap()["metadata"]["labels"]["neha.transfer"],
                json!("1"),
                "a retained transfer PVC keeps its index label"
            );
        }
    }
    for index in 0..50_u32 {
        let computer = computer_id(500 + index);
        let pvc = app
            .mock
            .get("persistentvolumeclaims", &pvc_name(&computer))
            .expect("an unrelated Worker PVC is untouched");
        assert!(pvc["metadata"]["labels"].get("neha.transfer").is_none());
    }
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(&orphan, 1))
            .is_none()
    );

    let requests = app.mock.requests();
    let gets: Vec<_> = requests
        .iter()
        .filter(|request| request.method == "GET")
        .collect();
    assert_eq!(
        gets.len(),
        8,
        "two base lists plus transfer Jobs, Secrets, indexed PVCs, Pods, Hold Pods, and one fresh \
         Jobs LIST before deleting an old orphan Secret: {requests:?}"
    );
    assert!(
        gets.iter().all(|request| request
            .query
            .as_deref()
            .is_some_and(|query| query.contains("labelSelector="))),
        "every reconcile read must be a label-selected LIST: {gets:?}"
    );
    assert!(
        !requests.iter().any(|request| request.method == "GET"
            && !request
                .query
                .as_deref()
                .is_some_and(|query| query.contains("labelSelector="))),
        "reconcile must not read individual transfer objects by name: {requests:?}"
    );
    let pvc_lists: Vec<_> = gets
        .iter()
        .filter(|request| request.path.ends_with("/persistentvolumeclaims"))
        .collect();
    assert_eq!(pvc_lists.len(), 2, "intent PVC list plus indexed PVC list");
    assert!(
        pvc_lists.iter().any(|request| request
            .query
            .as_deref()
            .is_some_and(|query| query.contains("neha.transfer"))),
        "the transfer PVC LIST must select the transfer index label: {pvc_lists:?}"
    );
}

#[tokio::test]
async fn retrying_an_archive_generation_repairs_a_missing_secret_and_job() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let archive_uri = worker_uri(COMPUTER, "archive");
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let xfer_name = transfer_secret_name(COMPUTER, 1);

    app.mock.fail_next_create("secrets");
    assert_eq!(
        app.call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.archive-generation"],
        json!("1")
    );
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.archive-intent")
            .is_some()
    );
    assert_eq!(pvc["metadata"]["labels"]["neha.has-intent"], json!("1"));
    assert!(app.mock.get("jobs", &job_name).is_none());
    assert!(app.mock.get("secrets", &xfer_name).is_none());

    let (status, body) = app
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(3),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(app.mock.get("jobs", &job_name).is_some());
    assert!(app.mock.get("secrets", &xfer_name).is_some());
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.archive-intent")
            .is_none()
    );
    assert!(pvc["metadata"]["labels"].get("neha.has-intent").is_none());
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));

    // A missing Job with the Secret and generation still recorded is repaired.
    app.mock.remove("jobs", &job_name);
    let (status, body) = app
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(4),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(app.mock.get("jobs", &job_name).is_some());
    assert!(app.mock.get("secrets", &xfer_name).is_some());
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));

    // A missing Secret under an active Job is recreated without replacing the Job.
    let job_uid = app.mock.get("jobs", &job_name).unwrap()["metadata"]["uid"].clone();
    app.mock.remove("secrets", &xfer_name);
    let (status, body) = app
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(5),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(app.mock.get("secrets", &xfer_name).is_some());
    assert_eq!(
        app.mock.get("jobs", &job_name).unwrap()["metadata"]["uid"],
        job_uid
    );
}

#[tokio::test]
async fn retrying_a_restore_generation_repairs_a_missing_secret_and_job() {
    // Failure while creating the Worker token Secret: PVC exists, everything
    // else is missing.
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    app.mock.fail_next_create("secrets");
    assert_eq!(
        app.call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_none()
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_none()
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("restore", COMPUTER, 1))
            .is_none()
    );
    // A status read in the interrupted state reports failed without patching
    // the PVC, so the same-generation retry can still repair the restore.
    let patches_before = app.mock.patches().len();
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
    assert_eq!(
        app.mock.patches().len(),
        patches_before,
        "GET /restore must not patch the PVC"
    );
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["annotations"]["neha.restore-state"],
        json!("running"),
        "GET /restore must not poison the crash-repair state"
    );
    let (status, body) = app
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(
        app.mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some()
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_some()
    );
    assert!(
        app.mock
            .get("jobs", &transfer_job_name("restore", COMPUTER, 1))
            .is_some()
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));

    // Failure while creating the restore Job: PVC and both Secrets exist, the
    // Job and the intent are left behind.
    let app = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    let job_name = transfer_job_name("restore", COMPUTER, 1);
    app.mock.fail_next_create("jobs");
    assert_eq!(
        app.call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.restore-intent")
            .is_some()
    );
    assert!(app.mock.get("jobs", &job_name).is_none());
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(COMPUTER, 1))
            .is_some()
    );
    let patches_before = app.mock.patches().len();
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
    assert_eq!(
        app.mock.patches().len(),
        patches_before,
        "GET /restore must not patch the PVC"
    );
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert_eq!(
        pvc["metadata"]["annotations"]["neha.restore-state"],
        json!("running"),
        "the interrupted restore intent keeps the crash-repair path"
    );
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.restore-intent")
            .is_some()
    );
    let (status, body) = app
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(app.mock.get("jobs", &job_name).is_some());
    let pvc = app
        .mock
        .get("persistentvolumeclaims", &pvc_name(COMPUTER))
        .unwrap();
    assert!(
        pvc["metadata"]["annotations"]
            .get("neha.restore-intent")
            .is_none()
    );
    let (_, body) = app.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));
}

#[tokio::test]
async fn a_terminal_transfer_secret_is_deleted_on_the_first_status_read() {
    // Archive complete.
    let archive = TestApp::new();
    archive
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    let archive_uri = worker_uri(COMPUTER, "archive");
    archive
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let xfer_name = transfer_secret_name(COMPUTER, 1);
    let (_, body) = archive.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));
    assert!(
        archive.mock.get("secrets", &xfer_name).is_some(),
        "a running archive keeps its credential Secret"
    );
    let job = archive.mock.get("jobs", &job_name).unwrap();
    let pod_name = format!("{job_name}-ok");
    seed_transfer_child(
        &archive.mock,
        COMPUTER,
        &job,
        &pod_name,
        "Succeeded",
        0,
        Some(&format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":64}}"#)),
    );
    archive.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    assert!(
        archive.mock.get("secrets", &xfer_name).is_some(),
        "the Secret stays until a status read observes the terminal Job"
    );
    let (_, body) = archive.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body["state"], json!("complete"));
    assert!(
        archive.mock.get("secrets", &xfer_name).is_none(),
        "a complete status read must delete the transfer Secret immediately"
    );
    // A repeated status read ignores the already-absent Secret.
    let (_, body) = archive.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body["state"], json!("complete"));

    // Archive failed.
    let archive_failed = TestApp::new();
    archive_failed
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    archive_failed
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    archive_failed.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (_, body) = archive_failed
        .call("GET", &archive_uri, None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
    assert!(archive_failed.mock.get("secrets", &xfer_name).is_none());

    // A recorded generation without its Job and without an intent reports
    // failed and removes the stale Secret.
    let orphan = TestApp::new();
    orphan
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    orphan
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    orphan.mock.remove("jobs", &job_name);
    assert!(orphan.mock.get("secrets", &xfer_name).is_some());
    let (_, body) = orphan.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
    assert!(orphan.mock.get("secrets", &xfer_name).is_none());

    // Restore complete.
    let restore = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    restore
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    let restore_job = transfer_job_name("restore", COMPUTER, 1);
    restore.mock.update_status(
        "jobs",
        &restore_job,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    assert!(restore.mock.get("secrets", &xfer_name).is_some());
    let (_, body) = restore.call("GET", &restore_uri, None, None, true).await;
    assert_eq!(body, json!({ "state": "complete", "generation": 1 }));
    assert!(restore.mock.get("secrets", &xfer_name).is_none());
    assert!(
        restore
            .mock
            .get("secrets", &format!("neha-tok-{COMPUTER}"))
            .is_some(),
        "the Worker token Secret is preserved for the subsequent start"
    );

    // Restore failed.
    let restore_failed = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    restore_failed
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    restore_failed.mock.update_status(
        "jobs",
        &restore_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    let (_, body) = restore_failed
        .call("GET", &restore_uri, None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "failed", "generation": 1 }));
    assert!(restore_failed.mock.get("secrets", &xfer_name).is_none());
}

#[tokio::test]
async fn retrying_a_terminal_transfer_generation_deletes_its_secret() {
    let archive = TestApp::new();
    archive
        .call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await;
    let archive_uri = worker_uri(COMPUTER, "archive");
    archive
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    let archive_job = transfer_job_name("archive", COMPUTER, 1);
    let xfer_name = transfer_secret_name(COMPUTER, 1);
    archive.mock.update_status(
        "jobs",
        &archive_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    assert!(archive.mock.get("secrets", &xfer_name).is_some());
    let (status, body) = archive
        .call(
            "POST",
            &archive_uri,
            Some(archive_body(COMPUTER, 1)),
            Some(3),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(archive.mock.get("secrets", &xfer_name).is_none());
    assert!(archive.mock.get("jobs", &archive_job).is_some());

    let restore = TestApp::new();
    let restore_uri = worker_uri(COMPUTER, "restore");
    restore
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(1),
            true,
        )
        .await;
    let restore_job = transfer_job_name("restore", COMPUTER, 1);
    restore.mock.update_status(
        "jobs",
        &restore_job,
        json!({ "active": 0, "conditions": [{ "type": "Failed", "status": "True" }] }),
    );
    assert!(restore.mock.get("secrets", &xfer_name).is_some());
    let (status, body) = restore
        .call(
            "POST",
            &restore_uri,
            Some(restore_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(restore.mock.get("secrets", &xfer_name).is_none());
    assert!(restore.mock.get("jobs", &restore_job).is_some());
}

#[tokio::test]
async fn archive_status_rejects_zero_small_or_malformed_metadata() {
    let app = TestApp::new();
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let archive_uri = worker_uri(COMPUTER, "archive");
    app.call(
        "POST",
        &archive_uri,
        Some(archive_body(COMPUTER, 1)),
        Some(2),
        true,
    )
    .await;
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let job = app.mock.get("jobs", &job_name).unwrap();
    let pod_name = format!("{job_name}-ok");
    seed_transfer_child(
        &app.mock,
        COMPUTER,
        &job,
        &pod_name,
        "Succeeded",
        0,
        Some(&format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":64}}"#)),
    );
    app.mock.update_status(
        "jobs",
        &job_name,
        json!({ "active": 0, "conditions": [{ "type": "Complete", "status": "True" }] }),
    );
    let bad_messages = [
        format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":0}}"#),
        format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":15}}"#),
        format!(r#"{{"sha256":"{TRANSFER_SHA}","bytes":64,"parts":0}}"#),
        r#"{"sha256":"not-a-digest","bytes":64}"#.to_owned(),
        r#"{"bytes":64}"#.to_owned(),
        "not-json".to_owned(),
    ];
    for message in bad_messages {
        app.mock.update_status(
            "pods",
            &pod_name,
            json!({
                "phase": "Succeeded",
                "containerStatuses": [{
                    "name": "transfer",
                    "image": "worker:test",
                    "imageId": "worker:test",
                    "ready": true,
                    "restartCount": 0,
                    "state": { "terminated": { "exitCode": 0, "message": message } },
                }],
            }),
        );
        let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
        assert_eq!(
            body,
            json!({ "state": "failed", "generation": 1 }),
            "message {message}"
        );
    }
    app.mock
        .update_status("pods", &pod_name, succeeded_status());
    let (_, body) = app.call("GET", &archive_uri, None, None, true).await;
    assert_eq!(
        body,
        json!({
            "state": "complete",
            "generation": 1,
            "sha256": TRANSFER_SHA,
            "bytes": 64,
        })
    );
}

#[tokio::test]
async fn reconciliation_does_not_delete_a_secret_created_after_the_jobs_snapshot() {
    let app = Arc::new(TestApp::new());
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    let (reached, release) = app.mock.pause_after_list("jobs");
    let reconcile_app = Arc::clone(&app);
    let reconcile = tokio::spawn(async move { reconcile_app.reconcile().await });
    await_reached(&reached).await;
    // The reconcile pass has an empty Jobs LIST snapshot. A concurrent archive
    // POST now creates the intent, Secret, and Job and clears the intent.
    let xfer_name = transfer_secret_name(COMPUTER, 1);
    let job_name = transfer_job_name("archive", COMPUTER, 1);
    let (status, body) = app
        .call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({ "generation": 1 }));
    assert!(app.mock.get("secrets", &xfer_name).is_some());
    assert!(app.mock.get("jobs", &job_name).is_some());
    release.notify_one();
    reconcile.await.unwrap();
    assert!(
        app.mock.get("secrets", &xfer_name).is_some(),
        "reconcile must not delete a Secret created after its Jobs snapshot"
    );
    assert!(app.mock.get("jobs", &job_name).is_some());
    assert_eq!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .unwrap()["metadata"]["labels"]["neha.transfer"],
        json!("1")
    );
    let (_, body) = app
        .call("GET", &worker_uri(COMPUTER, "archive"), None, None, true)
        .await;
    assert_eq!(body, json!({ "state": "running", "generation": 1 }));

    // The next pass sees the Job in its snapshot and keeps the Secret.
    app.reconcile().await;
    assert!(app.mock.get("secrets", &xfer_name).is_some());
    assert!(app.mock.get("jobs", &job_name).is_some());
}

#[tokio::test]
async fn young_and_unstamped_orphan_transfer_secrets_wait_for_creation_grace() {
    let app = TestApp::new();
    let young = computer_id(600);
    let unstamped = computer_id(601);
    let old = computer_id(602);
    for (computer, timestamp) in [
        (&young, Some("2099-01-01T00:00:00Z")),
        (&unstamped, None),
        (&old, Some("2000-01-01T00:00:00Z")),
    ] {
        let mut labels = labels_in(SPACE, computer);
        labels["neha.role"] = json!("transfer");
        let mut metadata = json!({
            "name": transfer_secret_name(computer, 1),
            "labels": labels,
        });
        if let Some(timestamp) = timestamp {
            metadata["creationTimestamp"] = json!(timestamp);
        }
        app.mock.seed(
            "secrets",
            json!({
                "metadata": metadata,
                "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
            }),
        );
    }
    app.reconcile().await;
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(&young, 1))
            .is_some(),
        "a young orphan Secret waits out the creation grace"
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(&unstamped, 1))
            .is_some(),
        "a missing creationTimestamp is treated as young"
    );
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(&old, 1))
            .is_none(),
        "an old orphan Secret is still removed"
    );

    // Once the young Secret ages past the grace it is removed too.
    let mut labels = labels_in(SPACE, &young);
    labels["neha.role"] = json!("transfer");
    app.mock.seed(
        "secrets",
        json!({
            "metadata": {
                "name": transfer_secret_name(&young, 1),
                "labels": labels,
                "creationTimestamp": "2000-01-01T00:00:00Z",
            },
            "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
        }),
    );
    app.reconcile().await;
    assert!(
        app.mock
            .get("secrets", &transfer_secret_name(&young, 1))
            .is_none()
    );
}

#[tokio::test]
async fn reconcile_treats_an_empty_space_label_as_no_space_without_deadlock() {
    let app = TestApp::new();
    let missing_secret = computer_id(700);
    let empty_secret = computer_id(701);
    let missing_job = computer_id(702);
    let empty_job = computer_id(703);

    let transfer_labels = |computer: &str, space: Option<&str>, generation: bool| {
        let mut labels = json!({
            "neha.worker": "1",
            "neha.role": "transfer",
            "neha.computer": computer,
        });
        if let Some(space) = space {
            labels["neha.space_id"] = json!(space);
        }
        if generation {
            labels["neha.archive-generation"] = json!("1");
        }
        labels
    };
    for (computer, space) in [
        (&missing_secret, None),
        (&empty_secret, Some("")),
        (&missing_job, None),
        (&empty_job, Some("")),
    ] {
        app.mock.seed(
            "secrets",
            json!({
                "metadata": {
                    "name": transfer_secret_name(computer, 1),
                    "labels": transfer_labels(computer, space, false),
                    "creationTimestamp": "2000-01-01T00:00:00Z",
                },
                "data": { "url": "aHR0cHM6Ly9leGFtcGxl", "headers": "e30=" },
            }),
        );
    }
    for (computer, space) in [(&missing_job, None), (&empty_job, Some(""))] {
        app.mock.seed(
            "jobs",
            json!({
                "metadata": {
                    "name": transfer_job_name("archive", computer, 1),
                    "labels": transfer_labels(computer, space, true),
                },
                "spec": {
                    "template": {
                        "spec": {
                            "containers": [{ "name": "transfer", "image": "worker:test" }],
                            "restartPolicy": "Never",
                            "volumes": [{
                                "name": "workspace",
                                "persistentVolumeClaim": { "claimName": pvc_name(computer) },
                            }],
                        },
                    },
                },
            }),
        );
    }

    tokio::time::timeout(Duration::from_secs(2), app.reconcile())
        .await
        .expect("mixed missing and empty space labels must not deadlock reconcile");
    assert!(
        app.mock.list("jobs").is_empty(),
        "orphan transfer Jobs with missing or empty Space labels are removed"
    );
    assert!(
        app.mock.list("secrets").is_empty(),
        "orphan transfer Secrets with missing or empty Space labels are removed"
    );
}

#[tokio::test]
async fn capacity_limits_queue_a_start_over_the_active_limit_and_resume_after_stop() {
    let app = TestApp::with_capacity_limits(1, None);
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    let (status, _, snapshot) = app
        .call_with_headers("GET", "/v1/capacity", None, None, true)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        snapshot,
        json!({ "active": 0, "limit": 1, "queued": 0, "pressure": "full" }),
        "the capacity route needs no X-Neha-Epoch; an unsynced Pod cache fails closed to Full"
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, false).await.0,
        StatusCode::UNAUTHORIZED,
        "capacity stays behind the shared Bearer token"
    );

    let invalid = app
        .call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({ "fair_key": "" })),
            Some(2),
            true,
        )
        .await;
    assert_eq!(invalid.0, StatusCode::BAD_REQUEST);
    assert!(
        app.mock.get("pods", &pod_name(COMPUTER)).is_none(),
        "an invalid start request must not create a Pod or queue entry"
    );
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!([1, 2])),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );

    let (status, headers, _) = app
        .call_with_headers("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        headers.contains_key("x-neha-capacity-pressure"),
        "a started answer carries its pressure header"
    );
    wait_for_supervisor(&app, "the first Worker Pod active", |supervisor| {
        supervisor.observed_active() == 1
    })
    .await;
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 0, "pressure": "full" })
    );

    let (status, headers, body) = app
        .call_with_headers(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            Some(json!({ "priority": "interactive", "fair_key": "owner-a" })),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        body,
        json!({
            "status": "queued",
            "retry_after_ms": 2000,
            "pressure": "full",
            "reason": "capacity_limit",
        })
    );
    assert_eq!(
        headers
            .get("x-neha-capacity-pressure")
            .and_then(|value| value.to_str().ok()),
        Some("full")
    );
    assert!(
        app.mock.get("pods", &pod_name(COMPUTER_2)).is_none(),
        "a queued start must not create a Pod"
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 1, "pressure": "full" })
    );

    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true,)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    wait_for_supervisor(&app, "the stopped Worker Pod gone", |supervisor| {
        supervisor.observed_active() == 0
    })
    .await;
    let (status, headers, _) = app
        .call_with_headers(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            Some(json!({ "priority": "interactive", "fair_key": "owner-a" })),
            Some(3),
            true,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "the next poll claims the promoted slot"
    );
    assert!(headers.contains_key("x-neha-capacity-pressure"));
    assert!(app.mock.get("pods", &pod_name(COMPUTER_2)).is_some());
    wait_for_supervisor(&app, "the second Worker Pod active", |supervisor| {
        supervisor.observed_active() == 1
    })
    .await;
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 0, "pressure": "full" })
    );
}

#[tokio::test]
async fn a_legacy_start_at_the_active_limit_answers_retryable_503() {
    let app = TestApp::with_capacity_limits(1, None);
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    wait_for_supervisor(&app, "the active Worker Pod", |supervisor| {
        supervisor.observed_active() == 1
    })
    .await;

    let (status, headers, body) = app
        .call_with_headers(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            None,
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("2")
    );
    assert!(
        body.get("code").is_none(),
        "a legacy queued answer must not use the capacity_exhausted code: {body}"
    );
    assert!(body["error"].is_string(), "{body}");
    assert!(
        app.mock.get("pods", &pod_name(COMPUTER_2)).is_none(),
        "a legacy 503 must not create a Pod"
    );

    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true,)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    wait_for_supervisor(&app, "the active slot freed", |supervisor| {
        supervisor.observed_active() == 0
    })
    .await;
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT,
        "a legacy client's retry succeeds once a slot is free"
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER_2)).is_some());
}

#[tokio::test]
async fn a_full_queue_answers_capacity_exhausted_without_creating_a_pod() {
    let app = TestApp::with_capacity_limits(1, Some(1));
    for computer in [COMPUTER, COMPUTER_2, COMPUTER_3] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    wait_for_supervisor(&app, "the active Worker Pod", |supervisor| {
        supervisor.observed_active() == 1
    })
    .await;
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            Some(json!({ "fair_key": "owner-a" })),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED,
        "the configured one-entry queue accepts the first waiter"
    );

    for body in [Some(json!({ "fair_key": "owner-b" })), None] {
        let (status, response) = app
            .call(
                "POST",
                &worker_uri(COMPUTER_3, "start"),
                body.clone(),
                Some(3),
                true,
            )
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response,
            json!({
                "code": "capacity_exhausted",
                "error": "hosted compute queue is full",
            }),
            "both clients receive the stable exhausted code"
        );
    }
    assert!(
        app.mock.get("pods", &pod_name(COMPUTER_3)).is_none(),
        "a full queue must not create a Pod"
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 1, "pressure": "full" })
    );
}

#[tokio::test]
async fn capacity_counts_only_nonterminal_managed_worker_pods() {
    let app = TestApp::with_capacity_limits(5, None);
    let space = SPACE;
    seed_worker_pod(
        &app.mock,
        COMPUTER,
        &pod_name(COMPUTER),
        labels_in(space, COMPUTER),
        Some(json!({ "phase": "Running" })),
        false,
    );
    seed_worker_pod(
        &app.mock,
        COMPUTER_2,
        &pod_name(COMPUTER_2),
        labels_in(space, COMPUTER_2),
        Some(json!({ "phase": "Pending" })),
        false,
    );
    seed_worker_pod(
        &app.mock,
        COMPUTER_3,
        &pod_name(COMPUTER_3),
        labels_in(space, COMPUTER_3),
        None,
        false,
    );
    seed_worker_pod(
        &app.mock,
        COMPUTER_4,
        &pod_name(COMPUTER_4),
        labels_in(space, COMPUTER_4),
        Some(json!({ "phase": "Running" })),
        true,
    );
    for (seed, phase) in [(900, "Succeeded"), (901, "Failed")] {
        let computer = computer_id(seed);
        seed_worker_pod(
            &app.mock,
            &computer,
            &pod_name(&computer),
            labels_in(space, &computer),
            Some(json!({ "phase": phase })),
            false,
        );
    }
    let reset_child = computer_id(902);
    seed_worker_pod(
        &app.mock,
        &reset_child,
        &format!("neha-clean-{reset_child}-g1-abcde"),
        labels_in(space, &reset_child),
        Some(json!({ "phase": "Running" })),
        false,
    );
    let transfer = computer_id(903);
    let mut transfer_labels = labels_in(space, &transfer);
    transfer_labels["neha.role"] = json!("transfer");
    seed_worker_pod(
        &app.mock,
        &transfer,
        &format!("neha-archive-{transfer}-g1-abcde"),
        transfer_labels,
        Some(json!({ "phase": "Running" })),
        false,
    );
    let hold = computer_id(906);
    seed_worker_pod(
        &app.mock,
        &hold,
        &hold_pod_name(&hold),
        json!({
            "neha.role": "hold",
            "neha.computer": hold,
            "neha.space_id": space,
        }),
        Some(json!({ "phase": "Running" })),
        false,
    );
    seed_worker_pod(
        &app.mock,
        &computer_id(904),
        "foreign-pod",
        json!({}),
        Some(json!({ "phase": "Running" })),
        false,
    );

    assert_eq!(
        app.supervisor.observed_active(),
        0,
        "an unsynced cache reports no active capacity"
    );
    assert_eq!(
        app.supervisor.capacity_snapshot().active,
        0,
        "an unsynced cache never invents active Workers"
    );

    app.supervisor.resync_cache().await;
    let snapshot = app.call("GET", "/v1/capacity", None, None, true).await.1;
    assert_eq!(
        snapshot,
        json!({ "active": 4, "limit": 5, "queued": 0, "pressure": "high" }),
        "only non-terminal canonical Worker Pods count; terminal, reset-child, transfer, hold, and foreign Pods do not"
    );

    let fifth = computer_id(905);
    seed_worker_pod(
        &app.mock,
        &fifth,
        &pod_name(&fifth),
        labels_in(space, &fifth),
        Some(json!({ "phase": "Running" })),
        false,
    );
    wait_for_supervisor(&app, "the fifth active Pod", |supervisor| {
        supervisor.observed_active() == 5
    })
    .await;
    assert_eq!(
        app.supervisor.capacity_snapshot().pressure,
        neha::cluster::CapacityPressure::Full
    );

    app.mock.update_status(
        "pods",
        &pod_name(COMPUTER_4),
        json!({ "phase": "Succeeded" }),
    );
    wait_for_supervisor(
        &app,
        "the terminating terminal Pod to stop counting",
        |supervisor| supervisor.observed_active() == 4,
    )
    .await;
}

#[tokio::test]
async fn an_unschedulable_pending_worker_pod_queues_capable_clients() {
    let app = TestApp::new();
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    wait_for_supervisor(&app, "the first Worker Pod active", |supervisor| {
        supervisor.observed_active() == 1
    })
    .await;
    let pod_creates = || {
        app.mock
            .requests()
            .iter()
            .filter(|request| request.method == "POST" && request.path.ends_with("/pods"))
            .count()
    };
    assert_eq!(pod_creates(), 1);

    app.mock.update_status(
        "pods",
        &pod_name(COMPUTER),
        json!({
            "phase": "Pending",
            "conditions": [
                { "type": "PodScheduled", "status": "False", "reason": "Unschedulable" },
            ],
        }),
    );
    wait_for_supervisor(&app, "the unschedulable Pod observation", |supervisor| {
        supervisor.cluster_unschedulable()
    })
    .await;
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": null, "queued": 0, "pressure": "full" })
    );

    let (status, headers, body) = app
        .call_with_headers(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({ "priority": "interactive", "fair_key": "owner-a" })),
            Some(3),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        body,
        json!({
            "status": "queued",
            "retry_after_ms": 3000,
            "pressure": "full",
            "reason": "cluster_capacity",
        })
    );
    assert_eq!(
        headers
            .get("x-neha-capacity-pressure")
            .and_then(|value| value.to_str().ok()),
        Some("full")
    );
    assert_eq!(
        pod_creates(),
        1,
        "the unschedulable Pod is kept for the autoscaler and not recreated"
    );
    assert_eq!(
        app.mock.get("pods", &pod_name(COMPUTER)).unwrap()["status"]["phase"],
        json!("Pending")
    );

    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true,)
            .await
            .0,
        StatusCode::NO_CONTENT,
        "a legacy client still adopts the existing Pod"
    );
    assert_eq!(pod_creates(), 1);

    app.mock.update_status(
        "pods",
        &pod_name(COMPUTER),
        json!({
            "phase": "Pending",
            "conditions": [
                { "type": "PodScheduled", "status": "False", "reason": "SchedulingGated" },
            ],
        }),
    );
    wait_for_supervisor(&app, "the gated Pod observation", |supervisor| {
        !supervisor.cluster_unschedulable()
    })
    .await;
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(5),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT,
        "only reason=Unschedulable queues a capable client"
    );
}

#[tokio::test]
async fn a_start_fails_closed_while_the_pod_reflector_is_unsynced() {
    let app = TestApp::with_capacity_limits(1, None);
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;

    let (reached, release) = app.mock.pause_after_get("pods", &pod_name(COMPUTER));
    let start_app = app.clone();
    let start = tokio::spawn(async move {
        start_app
            .call_with_headers(
                "POST",
                &worker_uri(COMPUTER, "start"),
                Some(json!({})),
                Some(2),
                true,
            )
            .await
    });
    reached.notified().await;
    // The start passed the mutation barrier and its first Pod read. The Pod
    // watch now expires and cannot reconnect while the Job watch stays healthy.
    app.mock.reject_watch_requests("pods", 500);
    app.mock.expire_watches("pods");
    wait_for_supervisor(&app, "the Pod reflector to lose readiness", |supervisor| {
        !supervisor.cache_synced()
    })
    .await;

    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 0, "limit": 1, "queued": 0, "pressure": "full" }),
        "an unsynced Pod cache never reports free capacity"
    );

    release.notify_one();
    let (status, headers, body) = start.await.expect("the start task finishes");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok()),
        Some("1"),
        "an unknown capacity is retryable"
    );
    assert_ne!(
        body.get("code").and_then(Value::as_str),
        Some("capacity_exhausted"),
        "unknown capacity must not look like a full queue: {body}"
    );
    assert!(body["error"].is_string(), "{body}");
    assert!(
        app.mock.get("pods", &pod_name(COMPUTER)).is_none(),
        "a start with unknown capacity must not create a Pod"
    );
}

#[tokio::test]
async fn a_job_reflector_failure_does_not_poison_capacity_or_admission() {
    let app = TestApp::with_capacity_limits(2, None);
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );

    let (reached, release) = app.mock.pause_after_get("pods", &pod_name(COMPUTER_2));
    let start_app = app.clone();
    let start = tokio::spawn(async move {
        start_app
            .call_with_headers(
                "POST",
                &worker_uri(COMPUTER_2, "start"),
                Some(json!({})),
                Some(2),
                true,
            )
            .await
    });
    reached.notified().await;
    // The start passed the mutation barrier; the Job watch now fails while the
    // Pod watch stays healthy.
    app.mock.reject_watch_requests("jobs", 500);
    app.mock.expire_watches("jobs");
    wait_for_supervisor(&app, "the Job reflector to lose readiness", |supervisor| {
        !supervisor.cache_synced()
    })
    .await;
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 2, "queued": 0, "pressure": "normal" }),
        "the Pod observation still counts the active Worker while Jobs reconnect"
    );

    release.notify_one();
    let (status, headers, _) = start.await.expect("the start task finishes");
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "a reconnect Job cache does not block admission on the healthy Pod observation"
    );
    assert_eq!(
        headers
            .get("x-neha-capacity-pressure")
            .and_then(|value| value.to_str().ok()),
        Some("full"),
        "the started answer counts both active Workers"
    );
    wait_for_supervisor(&app, "the second Worker Pod active", |supervisor| {
        supervisor.observed_active() == 2
    })
    .await;
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 2, "limit": 2, "queued": 0, "pressure": "full" })
    );
}

#[tokio::test]
async fn a_pending_pod_holds_its_slot_until_the_watch_delivers_it() {
    let app = TestApp::with_capacity_limits(1, None);
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;
    app.mock.suppress_watch_events();

    let (status, headers, _) = app
        .call_with_headers(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(2),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        headers
            .get("x-neha-capacity-pressure")
            .and_then(|value| value.to_str().ok()),
        Some("full"),
        "the freshly created Pod is already counted for the 204 pressure header"
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 0, "pressure": "full" }),
        "the watch has not delivered the new Pod, but the pending record counts it"
    );

    let (status, headers, body) = app
        .call_with_headers(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            Some(json!({ "priority": "interactive", "fair_key": "owner-a" })),
            Some(2),
            true,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "the second Worker must queue instead of over-admitting while the first Pod is pending"
    );
    assert_eq!(
        headers
            .get("x-neha-capacity-pressure")
            .and_then(|value| value.to_str().ok()),
        Some("full")
    );
    assert_eq!(body["reason"], json!("capacity_limit"));
    assert!(
        app.mock.get("pods", &pod_name(COMPUTER_2)).is_none(),
        "a queued start must not create a Pod"
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 1, "pressure": "full" })
    );
}

#[tokio::test]
async fn stopping_or_deleting_a_pending_worker_releases_its_slot() {
    let app = TestApp::with_capacity_limits(3, None);
    for computer in [COMPUTER, COMPUTER_2, COMPUTER_3] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;
    app.mock.suppress_watch_events();
    for computer in [COMPUTER, COMPUTER_2, COMPUTER_3] {
        assert_eq!(
            app.call(
                "POST",
                &worker_uri(computer, "start"),
                Some(json!({})),
                Some(2),
                true,
            )
            .await
            .0,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 3, "limit": 3, "queued": 0, "pressure": "full" })
    );

    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 2, "limit": 3, "queued": 0, "pressure": "normal" }),
        "stopping a pending Worker releases its slot"
    );
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER_2}?space_id={SPACE}"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 3, "queued": 0, "pressure": "normal" }),
        "deleting a pending Worker releases its slot"
    );
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 0, "limit": 3, "queued": 0, "pressure": "normal" }),
        "a Space-wide delete releases pending Workers too"
    );
}

#[tokio::test]
async fn a_pod_the_reflector_also_reports_is_counted_once() {
    let app = TestApp::with_capacity_limits(2, None);
    assert_eq!(
        app.call(
            "POST",
            "/v1/workers",
            Some(worker_body(COMPUTER, None)),
            Some(1),
            true,
        )
        .await
        .0,
        StatusCode::CREATED
    );
    seed_worker_pod(
        &app.mock,
        COMPUTER,
        &pod_name(COMPUTER),
        labels(COMPUTER),
        Some(json!({ "phase": "Running" })),
        false,
    );
    app.supervisor.start_cache();
    app.supervisor.wait_cache_synced().await;
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 2, "queued": 0, "pressure": "normal" })
    );

    // Adopting the Pod records a pending observation while the Pod key is
    // already in the reflector; the union must still count one Worker.
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(app.supervisor.observed_active(), 1);
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 2, "queued": 0, "pressure": "normal" }),
        "the pending record and the reflector Pod must not double count"
    );
}

#[tokio::test]
async fn resync_clears_the_admission_queue_and_the_next_poll_rebuilds_it() {
    let app = TestApp::with_capacity_limits(1, None);
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "start"),
            Some(json!({})),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    wait_for_supervisor(&app, "the active Worker Pod", |supervisor| {
        supervisor.observed_active() == 1
    })
    .await;
    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            Some(json!({ "fair_key": "owner-a" })),
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 1, "pressure": "full" })
    );

    app.supervisor.resync_cache().await;
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 0, "pressure": "full" }),
        "a resync forgets the previous Leader's queue and reservations"
    );

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the Unix epoch precedes now")
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX);
    let (status, body) = app
        .call(
            "POST",
            &worker_uri(COMPUTER_2, "start"),
            Some(json!({
                "priority": "interactive",
                "fair_key": "owner-a",
                "queued_since_ms": now_ms.saturating_sub(4_000),
            })),
            Some(3),
            true,
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["reason"], json!("capacity_limit"));
    assert_eq!(
        app.call("GET", "/v1/capacity", None, None, true).await.1,
        json!({ "active": 1, "limit": 1, "queued": 1, "pressure": "full" }),
        "the waiting Space rebuilds its queue entry on the next poll"
    );
}

#[test]
fn startup_rejects_invalid_capacity_environment_values() {
    for (name, value) in [
        ("NEHA_MAX_ACTIVE_WORKERS", "0"),
        ("NEHA_MAX_ACTIVE_WORKERS", "not-a-number"),
        ("NEHA_MAX_QUEUE_SIZE", "0"),
        ("NEHA_MAX_QUEUE_SIZE", "-3"),
    ] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_neha-supervisor-k8s"));
        command
            .env("NEHA_SUPERVISOR_TOKEN", "token")
            .env("NEHA_WORKER_IMAGE", "worker:test")
            .env(
                "NEHA_SPACE_URL",
                "http://neha-gateway.neha-system.svc.cluster.local",
            )
            .env_remove("NEHA_MAX_ACTIVE_WORKERS")
            .env_remove("NEHA_MAX_QUEUE_SIZE")
            .env(name, value);
        let output = command.output().expect("the Supervisor binary runs");
        assert_eq!(
            output.status.code(),
            Some(2),
            "{name}={value} must refuse startup"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(name) && stderr.contains(value),
            "{name}={value}: {stderr}"
        );
    }
}

fn hold_pod_name(computer: &str) -> String {
    format!("neha-hold-{computer}")
}

fn hold_labels(computer: &str) -> Value {
    json!({
        "neha.role": "hold",
        "neha.computer": computer,
        "neha.space_id": SPACE,
    })
}

fn hold_app(local_storage_hold: bool, karpenter_protect: bool) -> TestApp {
    let config = TestApp::base_config()
        .with_local_storage_hold(local_storage_hold)
        .with_karpenter_protect(karpenter_protect);
    TestApp::from_config(config, REQUEST_BUDGET, 64)
}

fn bind_pod(mock: &MockK8s, name: &str, node: &str) {
    let pod = mock.get("pods", name).expect("the Pod exists");
    let mut spec = pod["spec"].clone();
    spec["nodeName"] = json!(node);
    mock.update_spec("pods", name, spec);
}

fn seed_hold(
    mock: &MockK8s,
    computer: &str,
    space: &str,
    pvc_uid: Option<&str>,
    node: Option<&str>,
) {
    let mut metadata = json!({
        "name": hold_pod_name(computer),
        "labels": {
            "neha.role": "hold",
            "neha.computer": computer,
            "neha.space_id": space,
        },
        "annotations": { "neha.epoch": "0" },
    });
    if let Some(uid) = pvc_uid {
        metadata["ownerReferences"] = json!([{
            "apiVersion": "v1",
            "kind": "PersistentVolumeClaim",
            "name": pvc_name(computer),
            "uid": uid,
        }]);
    }
    let mut spec = json!({
        "containers": [{
            "name": "hold",
            "image": "registry.k8s.io/pause:3.10",
        }],
        "restartPolicy": "Always",
    });
    if let Some(node) = node {
        spec["nodeName"] = json!(node);
    }
    mock.seed(
        "pods",
        json!({
            "metadata": metadata,
            "spec": spec,
            "status": { "phase": "Running" },
        }),
    );
}

fn pvc_uid(mock: &MockK8s, computer: &str) -> String {
    mock.get("persistentvolumeclaims", &pvc_name(computer))
        .expect("the Worker PVC exists")["metadata"]["uid"]
        .as_str()
        .expect("the PVC has a uid")
        .to_owned()
}

#[tokio::test(start_paused = true)]
async fn stopping_a_bound_worker_creates_a_restricted_hold_pod() {
    let app = hold_app(true, false);
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    bind_pod(&app.mock, &pod_name(COMPUTER), "node-a");
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let uid = pvc_uid(&app.mock, COMPUTER);
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    let hold = app
        .mock
        .get("pods", &hold_pod_name(COMPUTER))
        .expect("the Hold Pod exists");
    assert_eq!(hold["metadata"]["labels"], hold_labels(COMPUTER));
    assert!(hold["metadata"]["labels"].get("neha.worker").is_none());
    assert_eq!(
        hold["metadata"]["ownerReferences"],
        json!([{
            "apiVersion": "v1",
            "kind": "PersistentVolumeClaim",
            "name": pvc_name(COMPUTER),
            "uid": uid,
        }])
    );
    assert_eq!(hold["metadata"]["annotations"]["neha.epoch"], "3");
    assert!(
        hold["metadata"]["annotations"]
            .get("karpenter.sh/do-not-disrupt")
            .is_none()
    );
    let spec = &hold["spec"];
    assert_eq!(spec["automountServiceAccountToken"], false);
    assert_eq!(spec["terminationGracePeriodSeconds"], 0);
    assert_eq!(spec["restartPolicy"], "Always");
    assert!(spec.get("volumes").is_none());
    let container = &spec["containers"][0];
    assert_eq!(container["image"], "registry.k8s.io/pause:3.10");
    assert!(container.get("env").is_none());
    assert!(container.get("volumeMounts").is_none());
    assert_eq!(
        container["resources"]["requests"],
        json!({ "cpu": "10m", "memory": "16Mi", "ephemeral-storage": "16Mi" })
    );
    assert_eq!(
        container["resources"]["limits"],
        json!({ "cpu": "50m", "memory": "32Mi", "ephemeral-storage": "32Mi" })
    );
    assert_eq!(container["securityContext"]["runAsUser"], 65535);
    assert_eq!(container["securityContext"]["runAsGroup"], 65535);
    assert_eq!(container["securityContext"]["runAsNonRoot"], true);
    assert_eq!(
        container["securityContext"]["allowPrivilegeEscalation"],
        false
    );
    assert_eq!(container["securityContext"]["readOnlyRootFilesystem"], true);
    assert_eq!(
        container["securityContext"]["capabilities"]["drop"],
        json!(["ALL"])
    );
    let pod_security = &spec["securityContext"];
    assert_eq!(pod_security["runAsUser"], 65535);
    assert_eq!(pod_security["runAsGroup"], 65535);
    assert_eq!(pod_security["runAsNonRoot"], true);
    assert_eq!(pod_security["seccompProfile"]["type"], "RuntimeDefault");
    let affinity = &spec["affinity"]["nodeAffinity"]["requiredDuringSchedulingIgnoredDuringExecution"]
        ["nodeSelectorTerms"][0]["matchExpressions"][0];
    assert_eq!(affinity["key"], "kubernetes.io/hostname");
    assert_eq!(affinity["operator"], "In");
    assert_eq!(affinity["values"], json!(["node-a"]));
    assert!(spec.get("nodeName").is_none());

    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(4), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        app.mock.get("pods", &hold_pod_name(COMPUTER)).is_some(),
        "a new, unbound Worker keeps the hold"
    );
    bind_pod(&app.mock, &pod_name(COMPUTER), "node-b");
    app.reconcile().await;
    assert!(
        app.mock.get("pods", &hold_pod_name(COMPUTER)).is_none(),
        "the hold is released after the Worker is scheduled"
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_some());
}

#[tokio::test(start_paused = true)]
async fn karpenter_protection_marks_workers_archive_jobs_and_holds() {
    let tolerations = json!([
        {
            "key": "node.kubernetes.io/unschedulable",
            "operator": "Exists",
            "effect": "NoSchedule",
        },
        {
            "key": "karpenter.sh/disrupted",
            "operator": "Exists",
            "effect": "NoSchedule",
        },
    ]);
    let app = hold_app(true, true);
    app.call(
        "POST",
        "/v1/workers",
        Some(worker_body(COMPUTER, None)),
        Some(1),
        true,
    )
    .await;
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let worker = app.mock.get("pods", &pod_name(COMPUTER)).unwrap();
    assert_eq!(
        worker["metadata"]["annotations"]["karpenter.sh/do-not-disrupt"],
        "true"
    );
    assert!(
        worker["metadata"]["labels"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| !key.contains("karpenter")),
        "Karpenter protection must not be stored as a label"
    );
    bind_pod(&app.mock, &pod_name(COMPUTER), "node-a");
    assert_eq!(
        app.call("POST", &worker_uri(COMPUTER, "stop"), None, Some(3), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    let hold = app.mock.get("pods", &hold_pod_name(COMPUTER)).unwrap();
    assert_eq!(
        hold["metadata"]["annotations"]["karpenter.sh/do-not-disrupt"],
        "true"
    );
    assert_eq!(hold["spec"]["tolerations"], tolerations);

    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER, "archive"),
            Some(archive_body(COMPUTER, 1)),
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let archive = app
        .mock
        .get("jobs", &transfer_job_name("archive", COMPUTER, 1))
        .unwrap();
    assert_eq!(
        archive["metadata"]["annotations"]["karpenter.sh/do-not-disrupt"],
        "true"
    );
    assert_eq!(
        archive["spec"]["template"]["metadata"]["annotations"]["karpenter.sh/do-not-disrupt"],
        "true"
    );
    assert_eq!(
        archive["spec"]["template"]["spec"]["tolerations"],
        tolerations
    );

    assert_eq!(
        app.call(
            "POST",
            &worker_uri(COMPUTER_2, "restore"),
            Some(restore_body(COMPUTER_2, 1)),
            Some(5),
            true,
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    let restore = app
        .mock
        .get("jobs", &transfer_job_name("restore", COMPUTER_2, 1))
        .unwrap();
    assert!(
        restore["metadata"]
            .get("annotations")
            .and_then(|annotations| annotations.get("karpenter.sh/do-not-disrupt"))
            .is_none()
    );
    assert!(
        restore["spec"]["template"]["metadata"]
            .get("annotations")
            .and_then(|annotations| annotations.get("karpenter.sh/do-not-disrupt"))
            .is_none()
    );
    assert!(
        restore["spec"]["template"]["spec"]
            .get("tolerations")
            .is_none(),
        "restore Jobs deliberately keep normal scheduling"
    );
}

#[tokio::test]
async fn holds_are_cleaned_with_the_switch_off_and_after_deleting_a_worker() {
    let app = TestApp::new();
    seed_pvc(&app.mock, COMPUTER, SPACE);
    let uid = pvc_uid(&app.mock, COMPUTER);
    seed_worker_pod(
        &app.mock,
        COMPUTER,
        &pod_name(COMPUTER),
        labels(COMPUTER),
        Some(json!({ "phase": "Running" })),
        false,
    );
    bind_pod(&app.mock, &pod_name(COMPUTER), "node-a");
    seed_hold(&app.mock, COMPUTER, SPACE, Some(&uid), None);
    app.reconcile().await;
    assert!(
        app.mock.get("pods", &hold_pod_name(COMPUTER)).is_none(),
        "a scheduled Worker's hold is removed while the switch is off"
    );

    seed_hold(&app.mock, COMPUTER_2, SPACE, None, None);
    app.reconcile().await;
    assert!(
        app.mock.get("pods", &hold_pod_name(COMPUTER_2)).is_none(),
        "an orphan hold with no PVC is removed"
    );

    seed_pvc(&app.mock, COMPUTER_3, SPACE);
    let uid = pvc_uid(&app.mock, COMPUTER_3);
    seed_worker_pod(
        &app.mock,
        COMPUTER_3,
        &pod_name(COMPUTER_3),
        labels(COMPUTER_3),
        Some(json!({ "phase": "Running" })),
        false,
    );
    seed_hold(&app.mock, COMPUTER_3, SPACE, Some(&uid), None);
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/workers/{COMPUTER_3}?space_id={SPACE}"),
            None,
            Some(2),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER_3))
            .is_none()
    );
    assert!(app.mock.get("pods", &hold_pod_name(COMPUTER_3)).is_none());
}

#[tokio::test(start_paused = true)]
async fn purging_a_space_releases_its_work_holds() {
    let app = hold_app(true, false);
    let workers = [(COMPUTER, "node-a"), (COMPUTER_2, "node-b")];
    for (computer, _) in workers {
        assert_eq!(
            app.create_worker(computer, None, 1).await,
            StatusCode::CREATED
        );
    }
    for (computer, node) in workers {
        assert_eq!(
            app.call("POST", &worker_uri(computer, "start"), None, Some(2), true)
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        bind_pod(&app.mock, &pod_name(computer), node);
    }
    for (computer, _) in workers {
        assert_eq!(
            app.call("POST", &worker_uri(computer, "stop"), None, Some(3), true)
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        assert!(app.mock.get("pods", &hold_pod_name(computer)).is_some());
    }
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
            None,
            Some(4),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    for computer in [COMPUTER, COMPUTER_2] {
        assert!(
            app.mock
                .get("persistentvolumeclaims", &pvc_name(computer))
                .is_none()
        );
        assert!(
            app.mock.get("pods", &hold_pod_name(computer)).is_none(),
            "keep_data=false releases each Worker's Hold Pod with its PVC"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn deleting_space_workers_creates_holds_only_for_bound_workers_when_keeping_data() {
    let app = hold_app(true, true);
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    for computer in [COMPUTER, COMPUTER_2] {
        assert_eq!(
            app.call("POST", &worker_uri(computer, "start"), None, Some(2), true)
                .await
                .0,
            StatusCode::NO_CONTENT
        );
    }
    // Bind COMPUTER; leave COMPUTER_2 Pending/unbound.
    bind_pod(&app.mock, &pod_name(COMPUTER), "node-a");

    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert!(app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert!(app.mock.get("pods", &pod_name(COMPUTER_2)).is_none());
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_some()
    );
    assert!(
        app.mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER_2))
            .is_some()
    );
    let hold = app
        .mock
        .get("pods", &hold_pod_name(COMPUTER))
        .expect("bound Worker gets a Hold Pod on keep_data=true");
    assert_eq!(hold["metadata"]["annotations"]["neha.epoch"], "3");
    assert_eq!(
        hold["metadata"]["annotations"]["karpenter.sh/do-not-disrupt"],
        "true"
    );
    assert!(
        app.mock.get("pods", &hold_pod_name(COMPUTER_2)).is_none(),
        "unbound Pending Worker does not get a Hold Pod"
    );

    // On keep_data=false, even a bound Worker gets no Hold Pod and PVCs are purged.
    let purge_app = hold_app(true, true);
    assert_eq!(
        purge_app
            .call(
                "POST",
                "/v1/workers",
                Some(worker_body(COMPUTER, None)),
                Some(1),
                true,
            )
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        purge_app
            .call("POST", &worker_uri(COMPUTER, "start"), None, Some(2), true)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    bind_pod(&purge_app.mock, &pod_name(COMPUTER), "node-b");
    assert_eq!(
        purge_app
            .call(
                "DELETE",
                &format!("/v1/spaces/{SPACE}/workers?keep_data=false"),
                None,
                Some(3),
                true,
            )
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert!(purge_app.mock.get("pods", &pod_name(COMPUTER)).is_none());
    assert!(
        purge_app
            .mock
            .get("pods", &hold_pod_name(COMPUTER))
            .is_none(),
        "keep_data=false must not create a Hold Pod"
    );
    assert!(
        purge_app
            .mock
            .get("persistentvolumeclaims", &pvc_name(COMPUTER))
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn deleting_a_space_with_three_bound_workers_shares_one_hold_wait_budget() {
    let app = hold_app(true, true);
    let workers = [
        (COMPUTER, "node-a"),
        (COMPUTER_2, "node-b"),
        (COMPUTER_3, "node-c"),
    ];
    for (computer, _) in workers {
        assert_eq!(
            app.call(
                "POST",
                "/v1/workers",
                Some(worker_body(computer, None)),
                Some(1),
                true,
            )
            .await
            .0,
            StatusCode::CREATED
        );
    }
    for (computer, node) in workers {
        assert_eq!(
            app.call("POST", &worker_uri(computer, "start"), None, Some(2), true)
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        bind_pod(&app.mock, &pod_name(computer), node);
    }

    // All 3 Hold Pods remain Pending; sharing one 3s wait deadline keeps the
    // Space freeze well within the 9s REQUEST_BUDGET.
    assert_eq!(
        app.call(
            "DELETE",
            &format!("/v1/spaces/{SPACE}/workers?keep_data=true"),
            None,
            Some(3),
            true,
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    for (computer, node) in workers {
        assert!(app.mock.get("pods", &pod_name(computer)).is_none());
        assert!(
            app.mock
                .get("persistentvolumeclaims", &pvc_name(computer))
                .is_some()
        );
        let hold = app
            .mock
            .get("pods", &hold_pod_name(computer))
            .expect("each bound Worker gets a Hold Pod");
        let affinity = &hold["spec"]["affinity"]["nodeAffinity"]["requiredDuringSchedulingIgnoredDuringExecution"]
            ["nodeSelectorTerms"][0]["matchExpressions"][0];
        assert_eq!(affinity["values"], json!([node]));
    }
}
