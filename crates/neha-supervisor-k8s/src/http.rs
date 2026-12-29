//! HTTP routing, authentication, and request validation.
//!
//! `/healthz` and `/readyz` are public probes. Every other route first
//! requires the shared Bearer token, including requests a Standby would
//! forward to the Leader, and every mutating route requires `X-Neha-Epoch`; a
//! missing or malformed epoch is a `400`, while an epoch older than durable
//! state is a `409`. Reset status is read-only and therefore needs no epoch.
//! Ports and Space addresses accept ASCII digits and letters only; Unicode
//! decimal digits are rejected.

use std::collections::{HashMap, HashSet};
use std::future::{Future, IntoFuture};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router, extract::Path};
use futures_util::FutureExt as _;
use neha::cluster::{
    CAPACITY_PRESSURE_HEADER, CapacityPressure, CreateWorkerRequest, PublicHostError,
    ResetAcceptedResponse, SpaceWorkersQuery, StartWorkerRequest, StartWorkerResponse,
    StartWorkerStatus, WorkerQuery,
};
use serde::de::DeserializeOwned;
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::Error;
use crate::leader::{FORWARDED_HEADER, FORWARDED_VALUE, LeaderTarget, LeaderTasks};
use crate::supervisor::{REQUEST_BUDGET, StartWorkerOutcome, Supervisor};
use crate::transfer::{
    ArchiveRequest, ArchiveStatusResponse, RestoreRequest, RestoreStatusResponse,
    TransferAcceptedResponse,
};

/// Tracks detached operations so shutdown can drain them.
#[derive(Default)]
pub struct TaskRegistry {
    tasks: Mutex<HashMap<u64, TrackedTask>>,
    next_id: AtomicU64,
    changed: Notify,
}

struct TrackedTask {
    operation: &'static str,
    location: String,
    handle: Option<JoinHandle<()>>,
}

impl TaskRegistry {
    fn reserve(&self, operation: &'static str, location: String) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.tasks.lock().expect("Supervisor task registry").insert(
            id,
            TrackedTask {
                operation,
                location,
                handle: None,
            },
        );
        id
    }

    fn set_handle(&self, id: u64, task: JoinHandle<()>) {
        let mut tasks = self.tasks.lock().expect("Supervisor task registry");
        if let Some(tracked) = tasks.get_mut(&id) {
            tracked.handle = Some(task);
        } else {
            task.abort();
        }
    }

    fn complete(&self, id: u64) {
        self.tasks
            .lock()
            .expect("Supervisor task registry")
            .remove(&id);
        self.changed.notify_waiters();
    }

    fn len(&self) -> usize {
        self.tasks.lock().expect("Supervisor task registry").len()
    }

    /// Aborts every accepted operation, used after the drain deadline.
    pub fn abort_all(&self) {
        let tasks = std::mem::take(&mut *self.tasks.lock().expect("Supervisor task registry"));
        for (_, tracked) in tasks {
            if let Some(task) = tracked.handle {
                task.abort();
            }
        }
    }

    /// Waits for accepted operations and returns the count abandoned on timeout.
    pub async fn drain(&self, timeout: Duration) -> usize {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.len() == 0 {
                return 0;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return self.abort_and_await().await;
            }
            tokio::select! {
                _ = &mut changed => {}
                _ = tokio::time::sleep_until(deadline) => {}
            }
        }
    }

    async fn abort_and_await(&self) -> usize {
        let tasks = std::mem::take(&mut *self.tasks.lock().expect("Supervisor task registry"));
        let mut handles = Vec::with_capacity(tasks.len());
        for (_, tracked) in tasks {
            if let Some(task) = tracked.handle {
                task.abort();
                handles.push((tracked.operation, tracked.location, task));
            }
        }
        let mut abandoned = 0;
        for (operation, location, task) in handles {
            if let Err(error) = task.await {
                abandoned += 1;
                tracing::error!(
                    target: "neha::supervisor",
                    operation,
                    location,
                    error = %error,
                    "Supervisor operation abandoned after the shutdown deadline"
                );
            }
        }
        abandoned
    }
}

/// State shared by the HTTP handlers.
pub struct AppState {
    supervisor: Arc<Supervisor>,
    token: String,
    budget: Duration,
    max_inflight: Arc<Semaphore>,
    registry: Arc<TaskRegistry>,
}

impl AppState {
    /// Builds HTTP state around a Supervisor and its shared token.
    #[must_use]
    pub fn new(supervisor: Arc<Supervisor>, token: impl Into<String>) -> Self {
        Self::with_budget(supervisor, token, REQUEST_BUDGET)
    }

    /// Builds HTTP state with an explicit request budget.
    #[must_use]
    pub fn with_budget(
        supervisor: Arc<Supervisor>,
        token: impl Into<String>,
        budget: Duration,
    ) -> Self {
        Self::with_limits(supervisor, token, budget, 64)
    }

    /// Builds HTTP state with an explicit in-flight capacity.
    #[must_use]
    pub fn with_limits(
        supervisor: Arc<Supervisor>,
        token: impl Into<String>,
        budget: Duration,
        max_inflight: usize,
    ) -> Self {
        Self::with_limits_and_registry(
            supervisor,
            token,
            budget,
            max_inflight,
            Arc::new(TaskRegistry::default()),
        )
    }

    /// Builds HTTP state with an explicit capacity and shared task registry.
    #[must_use]
    pub fn with_limits_and_registry(
        supervisor: Arc<Supervisor>,
        token: impl Into<String>,
        budget: Duration,
        max_inflight: usize,
        registry: Arc<TaskRegistry>,
    ) -> Self {
        Self {
            supervisor,
            token: token.into(),
            budget,
            max_inflight: Arc::new(Semaphore::new(max_inflight)),
            registry,
        }
    }
}

/// Maximum time the HTTP server may spend draining after a stop signal.
pub const SHUTDOWN_HTTP_GRACE: Duration = Duration::from_secs(12);
/// Maximum time accepted detached operations may drain after HTTP finishes.
pub const SHUTDOWN_REGISTRY_DRAIN: Duration = Duration::from_secs(15);
/// Overall budget covering the HTTP and registry shutdown phases.
pub const SHUTDOWN_OVERALL_BUDGET: Duration = Duration::from_secs(27);

/// Time budgets for the bounded Supervisor shutdown sequence.
#[derive(Clone, Copy, Debug)]
pub struct ShutdownBudget {
    /// Time the HTTP server may spend draining after a stop signal.
    pub http_grace: Duration,
    /// Time accepted detached operations may drain after HTTP finishes.
    pub registry_drain: Duration,
    /// Overall budget covering the HTTP and registry phases.
    pub overall: Duration,
}

impl Default for ShutdownBudget {
    fn default() -> Self {
        Self {
            http_grace: SHUTDOWN_HTTP_GRACE,
            registry_drain: SHUTDOWN_REGISTRY_DRAIN,
            overall: SHUTDOWN_OVERALL_BUDGET,
        }
    }
}

/// What the bounded shutdown sequence observed.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShutdownReport {
    /// Whether the HTTP graceful phase hit its deadline and was aborted.
    pub http_timed_out: bool,
    /// Operations abandoned after the registry drain deadline.
    pub abandoned_operations: usize,
}

/// The server and shutdown participants owned by the bounded shutdown path.
pub struct SupervisorServer {
    /// The bound HTTP listener for the Supervisor.
    pub listener: tokio::net::TcpListener,
    /// The Supervisor router.
    pub app: Router,
    /// The Supervisor shared with the handlers.
    pub supervisor: Arc<Supervisor>,
    /// The detached operation registry.
    pub registry: Arc<TaskRegistry>,
    /// Background Leader election and reconciliation tasks, when enabled.
    pub leader_tasks: Option<LeaderTasks>,
    /// The single-replica reconciliation loop, when enabled.
    pub reconciliation: Option<JoinHandle<()>>,
    /// The shutdown phase budgets.
    pub budget: ShutdownBudget,
}

/// Serves the Supervisor and runs the bounded shutdown sequence.
///
/// The stop signal first marks the replica draining, then waits for HTTP
/// connections up to the HTTP grace budget. A hung handler is dropped and its
/// registered operations are aborted at that deadline. Accepted operations
/// then drain within the remaining overall budget. Lease release and cache
/// shutdown always run after that, so a hung read or lock holder cannot hold
/// the leader Lease past the shutdown budget.
pub async fn serve_with_shutdown(
    server: SupervisorServer,
    shutdown: impl Future<Output = ()>,
) -> std::io::Result<ShutdownReport> {
    let SupervisorServer {
        listener,
        app,
        supervisor,
        registry,
        leader_tasks,
        reconciliation,
        budget,
    } = server;
    let drain = CancellationToken::new();
    let drain_waiter = drain.clone();
    let mut server = Box::pin(
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { drain_waiter.cancelled().await })
            .into_future(),
    );
    let mut shutdown = std::pin::pin!(shutdown);
    let mut http_deadline: Option<tokio::time::Instant> = None;
    let mut shutdown_started: Option<tokio::time::Instant> = None;
    let mut http_timed_out = false;
    let server_result: Option<std::io::Result<()>> = loop {
        if let Some(deadline) = http_deadline {
            tokio::select! {
                result = &mut server => break Some(result),
                _ = tokio::time::sleep_until(deadline) => {
                    http_timed_out = true;
                    let pending = registry.len();
                    tracing::error!(
                        target: "neha::supervisor",
                        event = "supervisor.shutdown_http_deadline",
                        pending_operations = pending,
                        "the HTTP server did not finish gracefully within the shutdown deadline; aborting in-flight work"
                    );
                    registry.abort_all();
                    break None;
                }
            }
        } else {
            tokio::select! {
                result = &mut server => break Some(result),
                _ = &mut shutdown => {
                    supervisor.begin_draining();
                    tracing::info!(
                        target: "neha::supervisor",
                        event = "supervisor.draining",
                        "the Supervisor is draining before shutdown"
                    );
                    let started = tokio::time::Instant::now();
                    shutdown_started = Some(started);
                    http_deadline = Some(started + budget.http_grace);
                    drain.cancel();
                }
            }
        }
    };
    drop(server);
    let mut abandoned_operations = 0;
    if !http_timed_out {
        let drain_budget = match shutdown_started {
            Some(started) => {
                let remaining = (started + budget.overall)
                    .saturating_duration_since(tokio::time::Instant::now());
                budget.registry_drain.min(remaining)
            }
            None => budget.registry_drain,
        };
        abandoned_operations = registry.drain(drain_budget).await;
    }
    if abandoned_operations > 0 {
        tracing::error!(
            target: "neha::supervisor",
            operations = abandoned_operations,
            "Supervisor operations abandoned after the shutdown deadline"
        );
    }
    supervisor.begin_draining();
    if let Some(tasks) = leader_tasks {
        tasks.shutdown(supervisor.leader()).await;
    }
    if let Some(reconciliation) = reconciliation {
        reconciliation.abort();
    }
    supervisor.stop_cache();
    let report = ShutdownReport {
        http_timed_out,
        abandoned_operations,
    };
    match server_result {
        Some(result) => result.map(|()| report),
        None => Ok(report),
    }
}

/// Builds the Supervisor HTTP router.
pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        .route("/v1/capacity", get(capacity))
        .route("/v1/workers", post(create_worker))
        .route("/v1/workers/{computer}/start", post(start_worker))
        .route("/v1/workers/{computer}/stop", post(stop_worker))
        .route(
            "/v1/workers/{computer}/reset",
            get(reset_status).post(reset_worker),
        )
        .route(
            "/v1/workers/{computer}/archive",
            get(archive_status)
                .post(archive_worker)
                .delete(cancel_archive),
        )
        .route(
            "/v1/workers/{computer}/restore",
            get(restore_status).post(restore_worker),
        )
        .route("/v1/workers/{computer}", delete(delete_worker))
        .route(
            "/v1/spaces/{space_id}/workers",
            delete(delete_space_workers),
        )
        .layer(from_fn_with_state(Arc::clone(&state), route_to_leader))
        .layer(from_fn_with_state(Arc::clone(&state), authorize));
    // Metrics are local to each replica so an Operator can scrape a Standby
    // too; they keep the same Bearer protection as the control API.
    let local = Router::new()
        .route("/metrics", get(metrics))
        .layer(from_fn_with_state(Arc::clone(&state), authorize));
    Router::new()
        .route("/healthz", get(health))
        .route("/readyz", get(readiness))
        .merge(local)
        .merge(protected)
        .with_state(state)
}

async fn health() -> Response {
    Json(json!({ "ok": true })).into_response()
}

async fn readiness(State(state): State<Arc<AppState>>) -> Response {
    let ready = state.supervisor.cache_synced() && !state.supervisor.is_draining();
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (status, Json(json!({ "ok": ready }))).into_response()
}

async fn capacity(State(state): State<Arc<AppState>>) -> Response {
    Json(state.supervisor.capacity_snapshot()).into_response()
}

async fn metrics(State(state): State<Arc<AppState>>) -> Response {
    // Refresh the capacity gauges from this replica's own observation before
    // the scrape. A Standby has no Leader to forward to here: its local view
    // reports `Full` while the Pod cache is unsynced and its last known active
    // count otherwise, so the scrape is always safe and never stale by omission.
    let _ = state.supervisor.capacity_snapshot();
    let instruments = neha_telemetry::metrics::install();
    instruments.scrape();
    match instruments.render() {
        Ok(body) => {
            let mut response = body.into_response();
            response.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::header::HeaderValue::from_static(
                    "text/plain; version=0.0.4; charset=utf-8",
                ),
            );
            response
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "the Supervisor metrics could not be rendered",
        )
            .into_response(),
    }
}

fn with_pressure(mut response: Response, pressure: CapacityPressure) -> Response {
    response.headers_mut().insert(
        axum::http::header::HeaderName::from_static(CAPACITY_PRESSURE_HEADER),
        axum::http::header::HeaderValue::from_static(pressure.as_str()),
    );
    response
}

/// Refuses new work while draining and routes Standby requests to the Leader.
///
/// Every replica answers `/healthz` and `/readyz` locally. Mutating and read
/// API routes are served by the ready Leader; a Standby transparently forwards
/// them with the anti-loop header, and returns a retryable 503 when no ready
/// Leader exists or when the request already came from another Supervisor.
/// Authorization is the outer layer, so an unauthenticated request is refused
/// before a Standby buffers its body or forwards it. A Standby holds one
/// `max_inflight` permit for the buffered body and the whole forward, while a
/// Leader leaves that accounting to `spawn_operation`.
async fn route_to_leader(
    State(state): State<Arc<AppState>>,
    request: Request,
    next: Next,
) -> Response {
    let supervisor = &state.supervisor;
    if supervisor.is_draining() {
        return Error::NotLeader.into_response();
    }
    let leader = supervisor.leader();
    if !leader.enabled() || leader.is_ready_leader() {
        return next.run(request).await;
    }
    let Ok(_permit) = state.max_inflight.clone().try_acquire_owned() else {
        return Error::NotLeader.into_response();
    };
    if request.headers().contains_key(FORWARDED_HEADER) {
        return Error::NotLeader.into_response();
    }
    let Some(target) = leader.forward_target() else {
        return Error::NotLeader.into_response();
    };
    match forward_to_leader(supervisor.leader().http_client(), &target, request).await {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.forward_failed",
                leader_pod = target.pod_id(),
                leader_addr = %target.addr(),
                %error,
                "a Standby could not forward a request to the Leader"
            );
            Error::NotLeader.into_response()
        }
    }
}

/// Forwards one HTTP request to the Leader Pod without following redirects.
async fn forward_to_leader(
    client: &reqwest::Client,
    target: &LeaderTarget,
    request: Request,
) -> Result<Response, String> {
    const MAX_FORWARD_BODY_BYTES: usize = 4 * 1024 * 1024;
    let (parts, body) = request.into_parts();
    let path = parts
        .uri
        .path_and_query()
        .map_or("/", |query| query.as_str());
    let body = axum::body::to_bytes(body, MAX_FORWARD_BODY_BYTES)
        .await
        .map_err(|error| format!("the request body could not be read: {error}"))?;
    let mut headers = end_to_end_headers(&parts.headers);
    headers.insert(
        reqwest::header::HeaderName::from_static(FORWARDED_HEADER),
        reqwest::header::HeaderValue::from_static(FORWARDED_VALUE),
    );
    let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())
        .map_err(|error| format!("the request method is invalid: {error}"))?;
    let url = format!("http://{}{}", target.addr(), path);
    let mut builder = client.request(method, url).headers(headers);
    if !body.is_empty() {
        builder = builder.body(body);
    }
    let response = builder
        .send()
        .await
        .map_err(|error| format!("the Leader request failed: {error}"))?;
    let status = StatusCode::from_u16(response.status().as_u16())
        .map_err(|error| format!("the Leader returned an invalid status: {error}"))?;
    let response_headers = response.headers().clone();
    let body = response
        .bytes()
        .await
        .map_err(|error| format!("the Leader response body failed: {error}"))?;
    let mut forwarded = Response::new(axum::body::Body::from(body));
    *forwarded.status_mut() = status;
    *forwarded.headers_mut() = end_to_end_headers(&response_headers);
    Ok(forwarded)
}

/// Copies end-to-end headers, preserving repeated values and dropping
/// hop-by-hop fields including those named by `Connection`.
fn end_to_end_headers(source: &HeaderMap) -> HeaderMap {
    let skipped = hop_by_hop_headers(source);
    let mut headers = HeaderMap::new();
    for (name, value) in source {
        if skipped.contains(name.as_str()) {
            continue;
        }
        headers.append(name.clone(), value.clone());
    }
    headers
}

fn hop_by_hop_headers(headers: &HeaderMap) -> HashSet<String> {
    let mut names: HashSet<String> = [
        "connection",
        "content-length",
        "host",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect();
    for value in headers.get_all(axum::http::header::CONNECTION) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for token in value.split(',') {
            let token = token.trim();
            if !token.is_empty() {
                names.insert(token.to_ascii_lowercase());
            }
        }
    }
    names
}

async fn authorize(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let provided = request
        .headers()
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let expected = format!("Bearer {}", state.token);
    if provided.as_bytes().ct_eq(expected.as_bytes()).into() {
        next.run(request).await
    } else {
        Error::Unauthorized.into_response()
    }
}

async fn create_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let request: CreateWorkerRequest = request_body(&body)?;
    let request = validated_worker(request, state.supervisor.public_base())?;
    let location = format!(
        "computer={} space={}",
        request.computer,
        request.space_id.as_deref().unwrap_or("-")
    );
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(&state, "create", location, async move {
        let response = supervisor.create_worker(request, epoch).await?;
        Ok((StatusCode::CREATED, Json(response)).into_response())
    })
    .await
}

/// Canonicalizes one create request with the shared Cluster contract.
fn validated_worker(
    request: CreateWorkerRequest,
    public_base: Option<&str>,
) -> Result<CreateWorkerRequest, Error> {
    let computer = identifier(&request.computer, "computer")?;
    let space_id = request
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let expected_workspace = neha::cluster::expected_workspace(&computer, space_id.as_deref());
    if request.workspace != expected_workspace {
        return Err(Error::BadRequest(
            "workspace does not match the Computer".to_owned(),
        ));
    }
    if let Some(public_host) = &request.public_host {
        validate_public_host(public_host, space_id.as_deref(), public_base)?;
    }
    if request.token.is_empty() {
        return Err(Error::BadRequest("token is required".to_owned()));
    }
    validated_image(request.image.as_deref())?;
    Ok(CreateWorkerRequest {
        computer,
        workspace: request.workspace,
        space_id,
        public_host: request.public_host,
        token: request.token,
        image: request.image.map(|image| image.trim().to_owned()),
    })
}

fn validated_image(image: Option<&str>) -> Result<(), Error> {
    if let Err(error) = neha::cluster::validate_worker_image(image) {
        return Err(Error::BadRequest(match error {
            neha::cluster::WorkerImageError::Empty => "image must not be empty".to_owned(),
            neha::cluster::WorkerImageError::NotAReference => {
                "image is not an image reference".to_owned()
            }
        }));
    }
    Ok(())
}

/// Resolves the optional `space_id` carried by both the query string and the
/// request body, refusing a disagreement between the two.
fn resolved_space_id(
    body_space: Option<&str>,
    query_space: Option<&str>,
) -> Result<Option<String>, Error> {
    let body_space = body_space
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let query_space = query_space
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    match (body_space, query_space) {
        (Some(body), Some(query)) if body != query => Err(Error::BadRequest(
            "space_id disagrees between the query string and the body".to_owned(),
        )),
        (Some(space), _) | (None, Some(space)) => Ok(Some(space)),
        (None, None) => Ok(None),
    }
}

fn validated_archive(
    mut request: ArchiveRequest,
    computer: &str,
    query_space: Option<&str>,
    public_base: Option<&str>,
) -> Result<ArchiveRequest, Error> {
    let computer = identifier(computer, "computer")?;
    request.space_id = resolved_space_id(request.space_id.as_deref(), query_space)?;
    let expected_workspace =
        neha::cluster::expected_workspace(&computer, request.space_id.as_deref());
    if request.workspace != expected_workspace {
        return Err(Error::BadRequest(
            "workspace does not match the Computer".to_owned(),
        ));
    }
    if let Some(public_host) = &request.public_host {
        validate_public_host(public_host, request.space_id.as_deref(), public_base)?;
    }
    if request.generation == 0 {
        return Err(Error::BadRequest(
            "generation must be greater than zero".to_owned(),
        ));
    }
    crate::transfer::validate_transfer_url(&request.url, "url").map_err(Error::BadRequest)?;
    crate::transfer::encode_transfer_headers(&request.headers).map_err(Error::BadRequest)?;
    Ok(request)
}

fn validated_restore(
    mut request: RestoreRequest,
    computer: &str,
    query_space: Option<&str>,
    public_base: Option<&str>,
) -> Result<RestoreRequest, Error> {
    let computer = identifier(computer, "computer")?;
    request.space_id = resolved_space_id(request.space_id.as_deref(), query_space)?;
    let expected_workspace =
        neha::cluster::expected_workspace(&computer, request.space_id.as_deref());
    if request.workspace != expected_workspace {
        return Err(Error::BadRequest(
            "workspace does not match the Computer".to_owned(),
        ));
    }
    if let Some(public_host) = &request.public_host {
        validate_public_host(public_host, request.space_id.as_deref(), public_base)?;
    }
    if request.token.is_empty() {
        return Err(Error::BadRequest("token is required".to_owned()));
    }
    validated_image(request.image.as_deref())?;
    if request.generation == 0 {
        return Err(Error::BadRequest(
            "generation must be greater than zero".to_owned(),
        ));
    }
    crate::transfer::validate_transfer_url(&request.download_url, "download_url")
        .map_err(Error::BadRequest)?;
    crate::transfer::encode_transfer_headers(&request.download_headers)
        .map_err(Error::BadRequest)?;
    request.sha256 =
        crate::transfer::normalize_sha256(&request.sha256).map_err(Error::BadRequest)?;
    Ok(request)
}

async fn start_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
    body: Bytes,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let request = if body.is_empty() {
        None
    } else {
        let request: StartWorkerRequest = request_body(&body)?;
        request.validate().map_err(Error::BadRequest)?;
        Some(request)
    };
    let supervisor = Arc::clone(&state.supervisor);
    let location = format!(
        "computer={computer} space={}",
        space_id.as_deref().unwrap_or("-")
    );
    spawn_operation(&state, "start", location, async move {
        let outcome = supervisor
            .start_worker_with(&computer, space_id.as_deref(), epoch, request.as_ref())
            .await?;
        match outcome {
            StartWorkerOutcome::Started => {
                let pressure = supervisor.capacity_snapshot().pressure;
                Ok(with_pressure(
                    StatusCode::NO_CONTENT.into_response(),
                    pressure,
                ))
            }
            StartWorkerOutcome::Queued {
                retry_after,
                reason,
                pressure,
            } => {
                if request.is_some() {
                    let retry_after_ms = u64::try_from(retry_after.as_millis()).unwrap_or(u64::MAX);
                    let body = StartWorkerResponse {
                        status: StartWorkerStatus::Queued,
                        retry_after_ms,
                        pressure,
                        reason: Some(reason),
                    };
                    let response = (StatusCode::ACCEPTED, Json(body)).into_response();
                    Ok(with_pressure(response, pressure))
                } else {
                    let response = (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(axum::http::header::RETRY_AFTER, "2")],
                        Json(json!({ "error": "hosted compute is at capacity; retry" })),
                    )
                        .into_response();
                    Ok(with_pressure(response, pressure))
                }
            }
        }
    })
    .await
}

async fn stop_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "stop",
        format!(
            "computer={computer} space={}",
            space_id.as_deref().unwrap_or("-")
        ),
        async move {
            supervisor
                .stop_worker(&computer, space_id.as_deref(), epoch)
                .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        },
    )
    .await
}

async fn reset_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "reset",
        format!(
            "computer={computer} space={}",
            space_id.as_deref().unwrap_or("-")
        ),
        async move {
            let generation = supervisor
                .reset_worker(&computer, space_id.as_deref(), epoch)
                .await?;
            Ok((
                StatusCode::ACCEPTED,
                Json(ResetAcceptedResponse { generation }),
            )
                .into_response())
        },
    )
    .await
}

async fn reset_status(
    State(state): State<Arc<AppState>>,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "reset_status",
        format!(
            "computer={computer} space={}",
            space_id.as_deref().unwrap_or("-")
        ),
        async move {
            let status = supervisor
                .reset_status(&computer, space_id.as_deref())
                .await?;
            Ok(Json(status).into_response())
        },
    )
    .await
}

async fn delete_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "delete",
        format!(
            "computer={computer} space={}",
            space_id.as_deref().unwrap_or("-")
        ),
        async move {
            supervisor
                .delete_worker(&computer, space_id.as_deref(), epoch)
                .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        },
    )
    .await
}

async fn archive_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
    body: Bytes,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let request: ArchiveRequest = request_body(&body)?;
    let request = validated_archive(
        request,
        &computer,
        query.space_id.as_deref(),
        state.supervisor.public_base(),
    )?;
    let supervisor = Arc::clone(&state.supervisor);
    let location = format!(
        "computer={computer} space={}",
        request.space_id.as_deref().unwrap_or("-")
    );
    let generation = request.generation;
    spawn_operation(&state, "archive", location, async move {
        supervisor.archive_worker(&computer, epoch, request).await?;
        Ok((
            StatusCode::ACCEPTED,
            Json(TransferAcceptedResponse { generation }),
        )
            .into_response())
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelArchiveQuery {
    space_id: Option<String>,
    generation: std::num::NonZeroU64,
}

async fn cancel_archive(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<CancelArchiveQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = resolved_space_id(None, query.space_id.as_deref())?;
    let generation = query.generation.get();
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "cancel_archive",
        format!("computer={computer} generation={generation}"),
        async move {
            supervisor
                .cancel_archive_worker(&computer, space_id.as_deref(), epoch, generation)
                .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        },
    )
    .await
}

async fn archive_status(
    State(state): State<Arc<AppState>>,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "archive_status",
        format!(
            "computer={computer} space={}",
            space_id.as_deref().unwrap_or("-")
        ),
        async move {
            let status: ArchiveStatusResponse = supervisor
                .archive_status(&computer, space_id.as_deref())
                .await?;
            Ok(Json(status).into_response())
        },
    )
    .await
}

async fn restore_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
    body: Bytes,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let request: RestoreRequest = request_body(&body)?;
    let request = validated_restore(
        request,
        &computer,
        query.space_id.as_deref(),
        state.supervisor.public_base(),
    )?;
    let supervisor = Arc::clone(&state.supervisor);
    let location = format!(
        "computer={computer} space={}",
        request.space_id.as_deref().unwrap_or("-")
    );
    let generation = request.generation;
    spawn_operation(&state, "restore", location, async move {
        supervisor.restore_worker(&computer, epoch, request).await?;
        Ok((
            StatusCode::ACCEPTED,
            Json(TransferAcceptedResponse { generation }),
        )
            .into_response())
    })
    .await
}

async fn restore_status(
    State(state): State<Arc<AppState>>,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "restore_status",
        format!(
            "computer={computer} space={}",
            space_id.as_deref().unwrap_or("-")
        ),
        async move {
            let status: RestoreStatusResponse = supervisor
                .restore_status(&computer, space_id.as_deref())
                .await?;
            Ok(Json(status).into_response())
        },
    )
    .await
}

async fn delete_space_workers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(space_id): Path<String>,
    query: Result<Query<SpaceWorkersQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let space_id = identifier(&space_id, "space_id")?;
    let Query(query) = query.map_err(query_error)?;
    let keep_data = query.keep_data.unwrap_or(true);
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(
        &state,
        "delete_space",
        format!("space={space_id}"),
        async move {
            supervisor
                .delete_space_workers(&space_id, keep_data, epoch)
                .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        },
    )
    .await
}

async fn spawn_operation<F>(
    state: &AppState,
    operation: &'static str,
    location: String,
    future: F,
) -> Result<Response, Error>
where
    F: std::future::Future<Output = Result<Response, Error>> + Send + 'static,
{
    let permit = state
        .max_inflight
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::TooManyRequests)?;
    let (result_tx, result_rx) = tokio::sync::oneshot::channel();
    let registry = Arc::clone(&state.registry);
    let task_id = registry.reserve(operation, location);
    let task_registry = Arc::clone(&registry);
    let task = tokio::spawn(async move {
        let outcome = AssertUnwindSafe(async move {
            let _permit = permit;
            let result = run_operation(operation, future).await;
            match &result {
                Ok(response) => tracing::info!(
                    target: "neha::supervisor",
                    operation,
                    status = response.status().as_u16(),
                    "Supervisor operation completed"
                ),
                Err(error) => tracing::warn!(
                    target: "neha::supervisor",
                    operation,
                    error = %error,
                    "Supervisor operation failed"
                ),
            }
            result
        })
        .catch_unwind()
        .await;
        let result = outcome.unwrap_or_else(|_| {
            tracing::error!(
                target: "neha::supervisor",
                operation,
                "Supervisor operation panicked"
            );
            Err(Error::Internal("the Supervisor task panicked".to_owned()))
        });
        let _ = result_tx.send(result);
        task_registry.complete(task_id);
    });
    registry.set_handle(task_id, task);
    match tokio::time::timeout(state.budget, result_rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(Error::Internal(
            "the Supervisor task result was lost".to_owned(),
        )),
        Err(_) => Err(Error::RequestBudgetExhausted),
    }
}

async fn run_operation<F>(operation: &'static str, future: F) -> Result<Response, Error>
where
    F: std::future::Future<Output = Result<Response, Error>> + Send + 'static,
{
    match AssertUnwindSafe(future).catch_unwind().await {
        Ok(result) => result,
        Err(_) => {
            tracing::error!(
                target: "neha::supervisor",
                operation,
                "Supervisor operation panicked"
            );
            Err(Error::Internal("the Supervisor task panicked".to_owned()))
        }
    }
}

fn request_epoch(headers: &HeaderMap) -> Result<u64, Error> {
    let value = headers
        .get(neha::cluster::EPOCH_HEADER)
        .ok_or_else(|| Error::BadRequest("X-Neha-Epoch is required".to_owned()))?;
    let value = value
        .to_str()
        .map_err(|_| Error::BadRequest("X-Neha-Epoch is not valid".to_owned()))?;
    value
        .parse::<u64>()
        .map_err(|_| Error::BadRequest("X-Neha-Epoch is not a u64".to_owned()))
}

fn request_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    // The protocol body is an object. Serde would also accept a positional
    // array for a derived struct, so refuse anything else explicitly.
    let value: serde_json::Value = serde_json::from_slice(body)
        .map_err(|_| Error::BadRequest("the request body is not a valid JSON object".to_owned()))?;
    if !value.is_object() {
        return Err(Error::BadRequest(
            "the request body is not a valid JSON object".to_owned(),
        ));
    }
    serde_json::from_value(value)
        .map_err(|_| Error::BadRequest("the request body is not a valid JSON object".to_owned()))
}

fn identifier(value: &str, field: &str) -> Result<String, Error> {
    if neha::cluster::valid_identifier(value) {
        Ok(value.to_owned())
    } else {
        Err(Error::BadRequest(format!("{field} is not an identifier")))
    }
}

fn validate_public_host(
    value: &str,
    space_id: Option<&str>,
    public_base: Option<&str>,
) -> Result<(), Error> {
    match neha::cluster::validate_public_host(value, space_id, public_base) {
        Ok(()) => Ok(()),
        Err(PublicHostError::Required | PublicHostError::NotAHost) => {
            Err(Error::BadRequest("public_host is not a host".to_owned()))
        }
        Err(PublicHostError::InvalidPort) => Err(Error::BadRequest(
            "public_host port is not valid".to_owned(),
        )),
        Err(PublicHostError::LeavesDomain) => Err(Error::BadRequest(
            "public_host leaves the deployment domain".to_owned(),
        )),
        Err(PublicHostError::NotASpaceAddress) => Err(Error::BadRequest(
            "public_host is not a Space address".to_owned(),
        )),
    }
}

fn query_error(error: axum::extract::rejection::QueryRejection) -> Error {
    Error::BadRequest(format!("the query string is invalid: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use axum::http::Method;
    use std::net::SocketAddr;
    use std::sync::atomic::AtomicUsize;
    use tower::ServiceExt as _;

    use crate::config::Config;

    const TOKEN: &str = "supervisor-secret";
    const SPACE: &str = "01a22190-0000-7000-8000-000000000000";
    const COMPUTER: &str = "01a22191-0000-7000-8000-000000000000";

    fn config(leader_election: bool) -> Config {
        let config = Config::new("neha-workers", TOKEN);
        if leader_election {
            config
                .with_leader_election(
                    "supervisor-a",
                    "127.0.0.1:8787".parse().expect("a Pod address"),
                )
                .with_leader_timing(
                    Duration::from_secs(15),
                    Duration::from_millis(50),
                    Duration::from_secs(1),
                )
                .with_leader_request_timeout(Duration::from_millis(250))
        } else {
            config
        }
    }

    /// A kube client whose every request is answered with `404 NotFound`.
    fn not_found_client() -> kube::Client {
        let service =
            tower::service_fn(|_request: axum::http::Request<kube::client::Body>| async {
                let body = serde_json::json!({
                    "apiVersion": "v1",
                    "kind": "Status",
                    "metadata": {},
                    "status": "Failure",
                    "message": "not found",
                    "reason": "NotFound",
                    "code": 404,
                });
                Ok::<_, std::convert::Infallible>(
                    axum::http::Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .header("content-type", "application/json")
                        .body(axum::body::Body::from(
                            serde_json::to_vec(&body).expect("status JSON"),
                        ))
                        .expect("response builder"),
                )
            });
        kube::Client::new(service, "neha-workers")
    }

    fn supervisor(leader_election: bool) -> Arc<Supervisor> {
        Arc::new(Supervisor::new(not_found_client(), config(leader_election)))
    }

    fn app_state(supervisor: Arc<Supervisor>, max_inflight: usize) -> Arc<AppState> {
        Arc::new(AppState::with_limits(
            supervisor,
            TOKEN,
            Duration::from_secs(5),
            max_inflight,
        ))
    }

    #[derive(Clone)]
    struct FakeLeaderState {
        hits: Arc<AtomicUsize>,
        reached: Arc<Notify>,
        release: Arc<Notify>,
        gated: bool,
    }

    struct FakeLeader {
        addr: SocketAddr,
        hits: Arc<AtomicUsize>,
        reached: Arc<Notify>,
        release: Arc<Notify>,
        task: JoinHandle<()>,
    }

    async fn fake_leader_handler(State(state): State<FakeLeaderState>) -> Response {
        state.hits.fetch_add(1, Ordering::SeqCst);
        state.reached.notify_one();
        if state.gated {
            state.release.notified().await;
        }
        StatusCode::ACCEPTED.into_response()
    }

    async fn spawn_fake_leader(gated: bool) -> FakeLeader {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the fake Leader");
        let addr = listener.local_addr().expect("the fake Leader address");
        let hits = Arc::new(AtomicUsize::new(0));
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let app = Router::new()
            .fallback(fake_leader_handler)
            .with_state(FakeLeaderState {
                hits: Arc::clone(&hits),
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
                gated,
            });
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        FakeLeader {
            addr,
            hits,
            reached,
            release,
            task,
        }
    }

    async fn send(
        app: &Router,
        method: Method,
        uri: &str,
        authorization: Option<&str>,
        forwarded: bool,
    ) -> Response {
        let mut builder = axum::http::Request::builder().method(method).uri(uri);
        if let Some(authorization) = authorization {
            builder = builder.header("authorization", authorization);
        }
        if forwarded {
            builder = builder.header(FORWARDED_HEADER, "1");
        }
        app.clone()
            .oneshot(builder.body(axum::body::Body::empty()).expect("request"))
            .await
            .expect("router response")
    }

    fn reset_status_uri() -> String {
        format!("/v1/workers/{COMPUTER}/reset?space_id={SPACE}")
    }

    #[tokio::test]
    async fn unauthenticated_requests_never_reach_a_standby_forward() {
        let leader = spawn_fake_leader(false).await;
        let authorization = format!("Bearer {TOKEN}");
        let wrong = format!("Bearer {TOKEN}-wrong");
        let target = format!("leader@{}", leader.addr);
        let path = reset_status_uri();
        // (state, leader observed, draining, anti-loop header present)
        let cases = [
            ("with_leader", true, false, false),
            ("without_leader", false, false, false),
            ("draining", true, true, false),
            ("forwarded", true, false, true),
        ];
        for (state, observed_leader, draining, forwarded) in cases {
            let supervisor = supervisor(true);
            if observed_leader {
                supervisor.leader().test_set_standby_leader(&target);
            }
            if draining {
                supervisor.begin_draining();
            }
            let app = router(app_state(supervisor, 8));
            for authorization in [None, Some(wrong.as_str())] {
                let response = send(&app, Method::GET, &path, authorization, forwarded).await;
                assert_eq!(
                    response.status(),
                    StatusCode::UNAUTHORIZED,
                    "{state} accepted an unauthenticated request"
                );
            }
        }
        // The valid token is accepted by the same router shape so the rejection
        // above is authorization, not a broken request.
        let supervisor = supervisor(true);
        supervisor.leader().test_set_standby_leader(&target);
        let app = router(app_state(supervisor, 8));
        let response = send(&app, Method::GET, &path, Some(&authorization), false).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        tokio::task::yield_now().await;
        assert_eq!(
            leader.hits.load(Ordering::SeqCst),
            1,
            "only the authenticated request reached the Leader"
        );
        leader.task.abort();
    }

    #[tokio::test]
    async fn a_leader_serves_with_max_inflight_one_without_self_locking() {
        let supervisor = supervisor(true);
        supervisor.leader().test_mark_ready_leader();
        let app = router(app_state(supervisor, 1));
        let authorization = format!("Bearer {TOKEN}");
        let path = reset_status_uri();
        for attempt in 0..2 {
            let response = send(&app, Method::GET, &path, Some(&authorization), false).await;
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "attempt {attempt}: the Leader must dispatch its own operation"
            );
        }
    }

    #[tokio::test]
    async fn a_standby_forward_at_capacity_returns_retryable_503() {
        let leader = spawn_fake_leader(true).await;
        let supervisor = supervisor(true);
        supervisor
            .leader()
            .test_set_standby_leader(&format!("leader@{}", leader.addr));
        let app = router(app_state(supervisor, 1));
        let authorization = format!("Bearer {TOKEN}");
        let path = reset_status_uri();
        let first_app = app.clone();
        let first_authorization = authorization.clone();
        let first_path = path.clone();
        let first = tokio::spawn(async move {
            send(
                &first_app,
                Method::GET,
                &first_path,
                Some(&first_authorization),
                false,
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(5), leader.reached.notified())
            .await
            .expect("the Standby forwarded the first request");
        assert_eq!(leader.hits.load(Ordering::SeqCst), 1);
        let refused = send(&app, Method::GET, &path, Some(&authorization), false).await;
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            refused
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("1")
        );
        assert_eq!(
            leader.hits.load(Ordering::SeqCst),
            1,
            "the refused forward must not reach the Leader"
        );
        leader.release.notify_one();
        let first_response = first.await.expect("the first request joins");
        assert_eq!(first_response.status(), StatusCode::ACCEPTED);
        leader.task.abort();
    }

    #[test]
    fn end_to_end_headers_preserve_multi_values_and_drop_connection_named_fields() {
        let mut source = HeaderMap::new();
        source.append("x-multi", HeaderValue::from_static("one"));
        source.append("x-multi", HeaderValue::from_static("two"));
        source.insert("x-keep", HeaderValue::from_static("kept"));
        source.insert("x-hop", HeaderValue::from_static("dropped"));
        source.insert("keep-alive", HeaderValue::from_static("timeout=5"));
        source.insert("connection", HeaderValue::from_static("x-hop, keep-alive"));
        let copied = end_to_end_headers(&source);
        let multi: Vec<&str> = copied
            .get_all("x-multi")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect();
        assert_eq!(multi, vec!["one", "two"]);
        assert_eq!(
            copied.get("x-keep").and_then(|value| value.to_str().ok()),
            Some("kept")
        );
        assert!(copied.get("x-hop").is_none());
        assert!(copied.get("connection").is_none());
        assert!(copied.get("keep-alive").is_none());
        assert!(copied.get("host").is_none());
    }

    #[tokio::test]
    async fn graceful_drain_waits_for_an_accepted_operation() {
        let registry = Arc::new(TaskRegistry::default());
        let reached = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let task_reached = Arc::clone(&reached);
        let task_release = Arc::clone(&release);
        let task_registry = Arc::clone(&registry);
        let id = registry.reserve("drain-test", "test".to_owned());
        let task = tokio::spawn(async move {
            task_reached.notify_one();
            task_release.notified().await;
            task_registry.complete(id);
        });
        registry.set_handle(id, task);
        let drain_registry = Arc::clone(&registry);
        let drain = tokio::spawn(async move { drain_registry.drain(Duration::from_secs(1)).await });
        reached.notified().await;
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!drain.is_finished(), "drain returned before the operation");
        release.notify_one();
        assert_eq!(drain.await.unwrap(), 0);
    }

    #[tokio::test]
    async fn the_registry_keeps_only_unfinished_operations() {
        let registry = Arc::new(TaskRegistry::default());
        for index in 0..32 {
            let task_registry = Arc::clone(&registry);
            let id = registry.reserve("completed", format!("operation={index}"));
            let task = tokio::spawn(async move {
                task_registry.complete(id);
            });
            registry.set_handle(id, task);
        }
        let release = Arc::new(tokio::sync::Notify::new());
        let task_release = Arc::clone(&release);
        let task_registry = Arc::clone(&registry);
        let id = registry.reserve("unfinished", "computer=test".to_owned());
        let task = tokio::spawn(async move {
            task_release.notified().await;
            task_registry.complete(id);
        });
        registry.set_handle(id, task);
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.drain(Duration::from_millis(1)).await, 1);
        assert_eq!(registry.len(), 0);
        release.notify_one();
    }

    #[tokio::test]
    async fn a_panicking_operation_returns_internal() {
        let result = run_operation("panic-test", async { panic!("injected panic") }).await;
        assert!(matches!(result, Err(Error::Internal(_))));
    }

    #[test]
    fn the_create_body_must_be_a_json_object() {
        // Serde would accept a positional array for the derived request; the
        // Docker Supervisor refuses it, so this boundary must too.
        for body in [
            br#"[]"#.as_slice(),
            br#"["01a22339-d491-72c4-96c4-aa076e308e2e"]"#.as_slice(),
        ] {
            assert!(
                request_body::<CreateWorkerRequest>(body).is_err(),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn a_single_origin_public_host_skips_the_space_address_rule() {
        // The bare deployment domain serves the Space in a SingleOrigin
        // deployment; it has no Space label and no port of its own.
        assert!(validate_public_host("neha.test", Some("space"), Some("neha.test")).is_ok());
        assert!(
            validate_public_host("neha.test:443", Some("space"), Some("neha.test:443")).is_ok()
        );
        // A subdomain deployment keeps the single-label Space address rule.
        assert!(
            validate_public_host("work.neha.test:443", Some("space"), Some("neha.test:443"))
                .is_ok()
        );
        assert!(validate_public_host("ab.neha.test", Some("space"), Some("neha.test")).is_err());
        assert!(validate_public_host("neha.test.evil", Some("space"), Some("neha.test")).is_err());
        assert!(validate_public_host("evil.example", Some("space"), Some("neha.test")).is_err());
        // A Host without a Space keeps the Docker host rules.
        assert!(validate_public_host("odd_host", None, Some("neha.test")).is_ok());
    }

    fn fixture() -> serde_json::Value {
        serde_json::from_str(neha::cluster::SUPERVISOR_CONTRACT_FIXTURE)
            .expect("the Supervisor contract fixture is JSON")
    }

    #[test]
    fn the_shared_fixture_states_the_public_host_contract() {
        for case in fixture()["public_host"]
            .as_array()
            .expect("public_host cases")
        {
            let value = case["value"].as_str().expect("a case value");
            let space_id = case["space_id"].as_str();
            let public_base = case["public_base"].as_str();
            assert_eq!(
                validate_public_host(value, space_id, public_base).is_ok(),
                case.get("error").is_none(),
                "{case}"
            );
        }
    }

    #[test]
    fn the_shared_fixture_states_the_create_worker_contract() {
        for case in fixture()["create_worker"]
            .as_array()
            .expect("create_worker cases")
        {
            let request: CreateWorkerRequest = serde_json::from_value(case["request"].clone())
                .expect("a fixture request deserializes");
            assert_eq!(
                validated_worker(request, Some("neha.test")).is_ok(),
                case["valid"].as_bool().expect("a valid flag"),
                "{}",
                case["name"]
            );
        }
    }

    #[tokio::test]
    async fn the_metrics_route_refreshes_capacity_gauges_and_scrapes() {
        // No other unit test in this binary records the Supervisor capacity
        // gauges or scrapes, so this process-wide registry starts empty here.
        let supervisor = Arc::new(Supervisor::new(
            not_found_client(),
            Config::new("neha-workers", TOKEN).with_max_active(4),
        ));
        let app = router(app_state(Arc::clone(&supervisor), 4));
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .method(Method::GET)
                    .uri("/metrics")
                    .header(axum::http::header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8(bytes.to_vec()).unwrap();
        for expected in [
            "neha_supervisor_workers_active 0",
            "neha_supervisor_workers_limit 4",
            "neha_supervisor_queue_depth{priority=\"interactive\"} 0",
            "neha_supervisor_queue_depth{priority=\"unattended\"} 0",
            "neha_build_info{",
        ] {
            assert!(
                body.contains(expected),
                "the metrics route must refresh capacity and scrape before rendering; \
                 missing {expected} in {body}"
            );
        }
    }
}
