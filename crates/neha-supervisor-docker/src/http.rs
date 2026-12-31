//! The Supervisor's HTTP contract.
//!
//! `GET /healthz` is public. Every other route requires the shared Bearer
//! token, compared in constant time, and every Worker mutating route requires
//! `X-Neha-Epoch`; a missing or malformed epoch is a `400`, while an epoch
//! older than the Space's recorded high-water mark is a `409`. Read-only reset
//! status and `PUT /v1/local-space` registration need no epoch. The body and
//! status shapes match `neha-supervisor-k8s` so the Space's client needs no
//! branch, with one Local addition: `POST /v1/workers` answers `503` with
//! `Retry-After: 1` until the local Space registers its origin.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use neha::cluster::transfer::CancelArchiveQuery;
use neha::cluster::{
    ArchiveRequest, ArchiveStatusResponse, CAPACITY_PRESSURE_HEADER, CreateWorkerRequest,
    CreateWorkerResponse, ResetAcceptedResponse, ResetStatusResponse, RestoreRequest,
    RestoreStatusResponse, SpaceWorkersQuery, StartWorkerRequest, StartWorkerResponse,
    StartWorkerStatus, TransferAcceptedResponse, WorkerQuery, valid_identifier,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use subtle::ConstantTimeEq as _;

use crate::config::RuntimeMode;
use crate::error::Error;
use crate::supervisor::{StartWorkerOutcome, Supervisor};
use crate::worker::CreateWorker;

/// How long `POST /reset` waits for the background clear before answering
/// `202 Accepted` with its generation.
///
/// The Space's Supervisor client gives up after ten seconds, so the answer
/// arrives before that cutoff. A clear that outlives the wait keeps running on
/// the background task; the Space then follows `GET /reset` until it settles.
const DEFAULT_RESET_WAIT_TIMEOUT: Duration = Duration::from_secs(8);

/// The body of `PUT /v1/local-space`.
#[derive(Deserialize)]
struct RegisterSpaceRequest {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    host: Option<String>,
}

/// State shared by the Supervisor's handlers.
pub struct AppState {
    supervisor: Arc<Supervisor>,
    token: String,
    reset_wait_timeout: Duration,
}

impl AppState {
    /// Builds HTTP state around a Supervisor and its shared token.
    #[must_use]
    pub fn new(supervisor: Arc<Supervisor>, token: impl Into<String>) -> Self {
        Self {
            supervisor,
            token: token.into(),
            reset_wait_timeout: DEFAULT_RESET_WAIT_TIMEOUT,
        }
    }

    /// Overrides how long `POST /reset` waits before detaching and answering
    /// `202 Accepted`.
    #[must_use]
    pub fn with_reset_wait_timeout(mut self, timeout: Duration) -> Self {
        self.reset_wait_timeout = timeout;
        self
    }

    /// Returns the Supervisor the handlers use.
    #[must_use]
    pub fn supervisor(&self) -> &Arc<Supervisor> {
        &self.supervisor
    }
}

/// Builds the Supervisor router.
///
/// Only `GET /healthz` is public. Every other route — including unknown paths
/// and disallowed methods — runs through Bearer authentication first so an
/// unauthenticated caller cannot probe routes. `PUT /v1/local-space` is
/// registered only in [`RuntimeMode::Local`].
pub fn router(state: Arc<AppState>) -> Router {
    let mut app = Router::new()
        .route("/healthz", get(health))
        .route("/metrics", get(metrics))
        .route("/v1/workers", post(create_worker))
        .route("/v1/workers/{computer}/start", post(start_worker))
        .route("/v1/workers/{computer}/stop", post(stop_worker))
        .route("/v1/capacity", get(capacity))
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
        );
    if state.supervisor.mode() == RuntimeMode::Local {
        app = app.route("/v1/local-space", put(register_space));
    }
    app.layer(from_fn_with_state(Arc::clone(&state), authorize))
        .with_state(state)
}

async fn health(State(state): State<Arc<AppState>>) -> Response {
    match state.supervisor.ping_docker().await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(error) => {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.healthz.failed",
                error_message = %error,
                "Docker daemon ping failed during healthz"
            );
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "ok": false,
                    "error": "Docker daemon is not reachable",
                })),
            )
                .into_response()
        }
    }
}

async fn metrics(State(state): State<Arc<AppState>>) -> Response {
    // Refresh the capacity gauges from the live active set and admission queue
    // before the scrape, so a first scrape is not missing the latest values.
    let _ = state.supervisor.capacity_snapshot();
    let instruments = neha_telemetry::metrics::install();
    instruments.scrape();
    match instruments.render() {
        Ok(body) => {
            let mut response = body.into_response();
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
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

async fn authorize(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    if request.method() == Method::GET && request.uri().path() == "/healthz" {
        return next.run(request).await;
    }
    if state.token.is_empty() {
        return Error::Unauthorized.into_response();
    }
    let provided = request
        .headers()
        .get(header::AUTHORIZATION)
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
    let container = state
        .supervisor
        .ensure_worker(
            CreateWorker {
                computer: &request.computer,
                workspace: &request.workspace,
                space_id: request.space_id.as_deref(),
                public_host: request.public_host.as_deref(),
                token: &request.token,
                image: request.image.as_deref(),
            },
            epoch,
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(CreateWorkerResponse { container }),
    )
        .into_response())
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
    let space_id = worker_space_id(query)?;
    // An empty body is a legacy Space that does not understand queued starts;
    // a non-empty body must be a valid StartWorkerRequest. Unknown fields stay
    // accepted so a newer Space can add optional fields.
    let (request, queue_capable) = if body.is_empty() {
        (StartWorkerRequest::default(), false)
    } else {
        let request: StartWorkerRequest = request_body(&body)?;
        request.validate().map_err(Error::BadRequest)?;
        (request, true)
    };
    let outcome = state
        .supervisor
        .start_worker_with_request(&computer, space_id.as_deref(), epoch, &request)
        .await?;
    let pressure_header = HeaderName::from_static(CAPACITY_PRESSURE_HEADER);
    match outcome {
        StartWorkerOutcome::Started => {
            let pressure = state.supervisor.capacity_snapshot().pressure;
            let mut response = StatusCode::NO_CONTENT.into_response();
            response
                .headers_mut()
                .insert(pressure_header, HeaderValue::from_static(pressure.as_str()));
            Ok(response)
        }
        StartWorkerOutcome::Queued {
            retry_after,
            reason,
            pressure,
        } => {
            if queue_capable {
                let body = StartWorkerResponse {
                    status: StartWorkerStatus::Queued,
                    retry_after_ms: u64::try_from(retry_after.as_millis()).unwrap_or(u64::MAX),
                    pressure,
                    reason: Some(reason),
                };
                let mut response = (StatusCode::ACCEPTED, Json(body)).into_response();
                response
                    .headers_mut()
                    .insert(pressure_header, HeaderValue::from_static(pressure.as_str()));
                Ok(response)
            } else {
                // A legacy Space treats any 2xx as started, so a queued start
                // must stay a retryable 503 without the queue-full code.
                let mut response = (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({"error": "hosted compute capacity is full; retry shortly"})),
                )
                    .into_response();
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
                response
                    .headers_mut()
                    .insert(pressure_header, HeaderValue::from_static(pressure.as_str()));
                Ok(response)
            }
        }
    }
}

async fn capacity(State(state): State<Arc<AppState>>) -> Response {
    Json(state.supervisor.capacity_snapshot()).into_response()
}

async fn stop_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<StatusCode, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let space_id = worker_space_id(query)?;
    state
        .supervisor
        .stop_worker(&computer, space_id.as_deref(), epoch)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reset_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let space_id = worker_space_id(query)?;
    // The epoch, lock, running-Worker conflict, and generation are settled
    // before this call answers; only the clear itself is detached from the
    // request. A disconnected client drops this future, which detaches the
    // task instead of cancelling it.
    let started = state
        .supervisor
        .start_reset_worker(&computer, space_id.as_deref(), epoch)
        .await?;
    let generation = started.generation;
    match tokio::time::timeout(state.reset_wait_timeout, started.completion).await {
        Ok(Ok(result)) => result?,
        Ok(Err(error)) => {
            return Err(Error::Internal(format!(
                "the background reset task did not finish: {error}"
            )));
        }
        Err(_) => {
            tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.worker.reset_detached",
                computer_id = %computer,
                space_id = space_id.as_deref().unwrap_or(""),
                generation,
                "a Worker reset outlived the request wait; it continues in the background"
            );
        }
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(ResetAcceptedResponse { generation }),
    )
        .into_response())
}

async fn reset_status(
    State(state): State<Arc<AppState>>,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let computer = identifier(&computer, "computer")?;
    let space_id = worker_space_id(query)?;
    let (state, generation) = state
        .supervisor
        .reset_status(&computer, space_id.as_deref())?;
    Ok(Json(ResetStatusResponse { state, generation }).into_response())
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
    let space_id = worker_space_id(query)?;
    let request: ArchiveRequest = request_body(&body)?;
    let request = request
        .validated(
            &computer,
            space_id.as_deref(),
            state.supervisor.public_base(),
        )
        .map_err(Error::BadRequest)?;
    let generation = state
        .supervisor
        .archive_worker(&computer, epoch, request)
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(TransferAcceptedResponse { generation }),
    )
        .into_response())
}

async fn cancel_archive(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<CancelArchiveQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<StatusCode, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let Query(query) = query.map_err(query_error)?;
    let space_id = query
        .space_id
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    state
        .supervisor
        .cancel_archive_worker(
            &computer,
            space_id.as_deref(),
            epoch,
            query.generation.get(),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn archive_status(
    State(state): State<Arc<AppState>>,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let computer = identifier(&computer, "computer")?;
    let space_id = worker_space_id(query)?;
    let status: ArchiveStatusResponse = state
        .supervisor
        .archive_status(&computer, space_id.as_deref())
        .await?;
    Ok(Json(status).into_response())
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
    let space_id = worker_space_id(query)?;
    let request: RestoreRequest = request_body(&body)?;
    let request = request
        .validated(
            &computer,
            space_id.as_deref(),
            state.supervisor.public_base(),
        )
        .map_err(Error::BadRequest)?;
    let generation = state
        .supervisor
        .restore_worker(&computer, epoch, request)
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(TransferAcceptedResponse { generation }),
    )
        .into_response())
}

async fn restore_status(
    State(state): State<Arc<AppState>>,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, Error> {
    let computer = identifier(&computer, "computer")?;
    let space_id = worker_space_id(query)?;
    let status: RestoreStatusResponse = state
        .supervisor
        .restore_status(&computer, space_id.as_deref())
        .await?;
    Ok(Json(status).into_response())
}

async fn delete_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<StatusCode, Error> {
    let epoch = request_epoch(&headers)?;
    let computer = identifier(&computer, "computer")?;
    let space_id = worker_space_id(query)?;
    if !state
        .supervisor
        .delete_worker(&computer, space_id.as_deref(), epoch)
        .await?
    {
        return Err(Error::NotFound);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_space_workers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(space_id): Path<String>,
    query: Result<Query<SpaceWorkersQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<StatusCode, Error> {
    let epoch = request_epoch(&headers)?;
    let space_id = identifier(&space_id, "space_id")?;
    let Query(query) = query.map_err(query_error)?;
    let keep_data = query.keep_data.unwrap_or(true);
    state
        .supervisor
        .delete_space_workers(&space_id, keep_data, epoch)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn register_space(
    State(state): State<Arc<AppState>>,
    body: Bytes,
) -> Result<StatusCode, Error> {
    let request: RegisterSpaceRequest = request_body(&body)?;
    let url = request
        .url
        .as_deref()
        .ok_or_else(|| Error::BadRequest("url is required".to_owned()))?;
    let host = request
        .host
        .as_deref()
        .ok_or_else(|| Error::BadRequest("host is required".to_owned()))?;
    state.supervisor.register_space(url, host)?;
    Ok(StatusCode::NO_CONTENT)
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
    if valid_identifier(value) {
        Ok(value.to_owned())
    } else {
        Err(Error::BadRequest(format!("{field} is not an identifier")))
    }
}

fn worker_space_id(
    query: Result<Query<WorkerQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Option<String>, Error> {
    let Query(query) = query.map_err(query_error)?;
    query
        .space_id
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(|value| identifier(value, "space_id"))
        .transpose()
}

fn query_error(error: axum::extract::rejection::QueryRejection) -> Error {
    Error::BadRequest(format!("the query string is invalid: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::config::Resources;
    use crate::docker::{Docker, DockerError, DockerRequest};
    use crate::supervisor::Settings;
    use crate::worker::{WORKER_EGRESS_GUARD_LABEL, WORKER_EGRESS_GUARD_LABEL_VALUE};
    use axum::body::Body;
    use axum::http::{HeaderValue, Method, Request as HttpRequest};
    use futures_util::future::BoxFuture;
    use http_body_util::BodyExt as _;
    use neha::cluster::{
        CapacityPressure, CapacitySnapshot, StartWorkerResponse, StartWorkerStatus,
    };
    use serde_json::Value;
    use tower::ServiceExt as _;

    const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";
    const OTHER: &str = "01a22339-d491-72c4-96c4-aa076e308e2d";
    const THIRD: &str = "01a22339-d491-72c4-96c4-aa076e308e2c";
    const FOURTH: &str = "01a22339-d491-72c4-96c4-aa076e308e2b";
    const FIFTH: &str = "01a22339-d491-72c4-96c4-aa076e308e2a";
    const SIXTH: &str = "01a22339-d491-72c4-96c4-aa076e308e29";
    const TOKEN: &str = "supervisor-secret";

    type Handler = Box<dyn Fn(&DockerRequest) -> Result<Value, DockerError> + Send + Sync>;

    struct FakeDocker {
        calls: Mutex<Vec<DockerRequest>>,
        handler: Handler,
        /// The answer for `Docker::stream`, when it differs from `call`.
        stream_handler: Option<Handler>,
    }

    impl Docker for FakeDocker {
        fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>> {
            self.calls.lock().unwrap().push(request.clone());
            Box::pin(async move { (self.handler)(&request) })
        }

        fn stream<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<(), DockerError>> {
            self.calls.lock().unwrap().push(request.clone());
            Box::pin(async move {
                match &self.stream_handler {
                    Some(handler) => handler(&request).map(|_| ()),
                    None => (self.handler)(&request).map(|_| ()),
                }
            })
        }
    }

    fn created_handler(request: &DockerRequest) -> Result<Value, DockerError> {
        if request.method == crate::docker::DockerMethod::Get
            && request.path.starts_with("/containers/")
            && request.path.ends_with("/json")
        {
            return Err(DockerError::http(request, 404, "no such container"));
        }
        if request.path == "/volumes/create" {
            // A real engine returns the created volume; the Supervisor checks
            // the answer's ownership before mounting it.
            let body = request.body.clone().unwrap_or(Value::Null);
            return Ok(json!({
                "Name": body.get("Name").cloned().unwrap_or(Value::Null),
                "Labels": body.get("Labels").cloned().unwrap_or(json!({})),
            }));
        }
        if request.path.starts_with("/volumes?filters=") {
            return Ok(json!({"Volumes": []}));
        }
        if request.path.starts_with("/images/") {
            return Ok(json!({
                "Id": "image-id",
                "Config": {"Labels": {WORKER_EGRESS_GUARD_LABEL: WORKER_EGRESS_GUARD_LABEL_VALUE}},
            }));
        }
        if request.path.starts_with("/volumes/") {
            return Err(DockerError::http(request, 404, "no such volume"));
        }
        if request.path.starts_with("/containers/create") {
            return Ok(json!({"Id": "container-id"}));
        }
        // The label filter is the Supervisor's own; this fake only has to
        // answer an empty list for any Space cleanup.
        if request.path.starts_with("/containers/json") {
            return Ok(json!([]));
        }
        Err(DockerError::http(request, 500, "unexpected request"))
    }

    fn supervisor(
        handler: Handler,
    ) -> (
        Arc<Supervisor>,
        Arc<FakeDocker>,
        Arc<crate::bridge::BridgeState>,
    ) {
        supervisor_with_stream(handler, None)
    }

    fn supervisor_with_stream(
        handler: Handler,
        stream_handler: Option<Handler>,
    ) -> (
        Arc<Supervisor>,
        Arc<FakeDocker>,
        Arc<crate::bridge::BridgeState>,
    ) {
        supervisor_with_stream_limits(handler, stream_handler, None, None)
    }

    fn supervisor_with_limits(
        handler: Handler,
        max_active: Option<usize>,
        max_queue: Option<usize>,
    ) -> (
        Arc<Supervisor>,
        Arc<FakeDocker>,
        Arc<crate::bridge::BridgeState>,
    ) {
        supervisor_with_stream_limits(handler, None, max_active, max_queue)
    }

    fn supervisor_with_stream_limits(
        handler: Handler,
        stream_handler: Option<Handler>,
        max_active: Option<usize>,
        max_queue: Option<usize>,
    ) -> (
        Arc<Supervisor>,
        Arc<FakeDocker>,
        Arc<crate::bridge::BridgeState>,
    ) {
        let docker = Arc::new(FakeDocker {
            calls: Mutex::new(Vec::new()),
            handler,
            stream_handler,
        });
        let registration = Arc::new(std::sync::RwLock::new(None));
        let settings = Settings {
            mode: RuntimeMode::Local,
            image: "neha-worker:test".to_owned(),
            worker_bin: None,
            image_allowlist: neha::cluster::WorkerImageAllowlist::default(),
            pull_missing: true,
            storage: crate::config::StorageBackend::PerComputerVolume {
                volume_prefix: "neha-local-ws".to_owned(),
            },
            network: "bridge".to_owned(),
            egress: None,
            extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
            bridge_port: 8790,
            space_url: None,
            public_host: None,
            resources: Resources::default(),
            max_active,
            max_queue,
        };
        let supervisor = Arc::new(Supervisor::new(docker.clone(), settings, registration));
        let bridge = Arc::new(
            crate::bridge::BridgeState::new(Arc::new(std::sync::RwLock::new(None))).unwrap(),
        );
        (supervisor, docker, bridge)
    }

    fn app(registered: bool) -> (Router, Arc<Supervisor>, Arc<FakeDocker>) {
        let (supervisor, docker, _) = supervisor(Box::new(created_handler));
        if registered {
            supervisor
                .register_space("http://host.docker.internal:8790", "localhost:7337")
                .unwrap();
        }
        let router = router(Arc::new(AppState::new(Arc::clone(&supervisor), TOKEN)));
        (router, supervisor, docker)
    }

    #[tokio::test]
    async fn a_create_whose_image_is_being_pulled_answers_503_with_the_pull_code() {
        // The image inspect says absent and the fake pull completes instantly;
        // the create still answers the wait because the pull is detached from
        // the request.
        let missing_image = |request: &DockerRequest| {
            if request.path.starts_with("/containers/") && request.path.ends_with("/json") {
                return Err(DockerError::http(request, 404, "no such container"));
            }
            if request.path.starts_with("/images/") {
                Err(DockerError::http(request, 404, "no such image"))
            } else {
                Ok(json!({}))
            }
        };
        let (supervisor, docker, _) =
            supervisor_with_stream(Box::new(missing_image), Some(Box::new(|_| Ok(Value::Null))));
        supervisor
            .register_space("http://host.docker.internal:8790", "localhost:7337")
            .unwrap();
        let app = router(Arc::new(AppState::new(Arc::clone(&supervisor), TOKEN)));

        let create = HttpRequest::builder()
            .method(Method::POST)
            .uri("/v1/workers")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(neha::cluster::EPOCH_HEADER, "0")
            .body(create_body())
            .unwrap();
        let response = app.oneshot(create).await.unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("2")
        );
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
            json!({
                "error": "the Worker image is being pulled; retry in a moment",
                "code": "image_pulling",
            })
        );
        assert!(
            docker
                .calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| !call.path.starts_with("/containers/create")),
            "a pulling image creates no container"
        );
    }

    #[tokio::test]
    async fn a_create_after_the_background_pull_answers_201() {
        use std::sync::atomic::{AtomicBool, Ordering};

        // The image appears only after the fake pull stream ran, like a real
        // registry completing a download.
        let pulled = Arc::new(AtomicBool::new(false));
        let inspected = Arc::clone(&pulled);
        let completed = Arc::clone(&pulled);
        let handler = move |request: &DockerRequest| {
            if request.path.starts_with("/images/") && request.path.ends_with("/json") {
                return if inspected.load(Ordering::SeqCst) {
                    Ok(json!({"Id": "image-id"}))
                } else {
                    Err(DockerError::http(request, 404, "no such image"))
                };
            }
            created_handler(request)
        };
        let (supervisor, docker, _) = supervisor_with_stream(
            Box::new(handler),
            Some(Box::new(move |_: &DockerRequest| {
                completed.store(true, Ordering::SeqCst);
                Ok(Value::Null)
            })),
        );
        supervisor
            .register_space("http://host.docker.internal:8790", "localhost:7337")
            .unwrap();
        let app = router(Arc::new(AppState::new(supervisor, TOKEN)));

        let create = || {
            HttpRequest::builder()
                .method(Method::POST)
                .uri("/v1/workers")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(neha::cluster::EPOCH_HEADER, "0")
                .body(create_body())
                .unwrap()
        };
        let first = app.clone().oneshot(create()).await.unwrap();
        assert_eq!(first.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_text(first).await.contains("image_pulling"));

        // The next request after the pull completes creates the container.
        let mut container = None;
        for _ in 0..100 {
            let response = app.clone().oneshot(create()).await.unwrap();
            let status = response.status();
            if status == StatusCode::CREATED {
                container = Some(body_text(response).await);
                break;
            }
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            tokio::task::yield_now().await;
        }
        let container = container.expect("the create after the pull must answer 201");
        assert_eq!(
            serde_json::from_str::<Value>(&container).unwrap(),
            json!({"container": "container-id"})
        );
        assert_eq!(
            docker
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.path.starts_with("/images/create"))
                .count(),
            1,
            "one background pull serves every create"
        );
    }

    async fn body_text(response: Response) -> String {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn request(method: Method, path: &str) -> HttpRequest<Body> {
        HttpRequest::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap()
    }

    fn epoch_request(method: Method, path: &str, epoch: u64) -> HttpRequest<Body> {
        HttpRequest::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
            .body(Body::empty())
            .unwrap()
    }

    fn create_body() -> Body {
        Body::from(
            json!({
                "computer": COMPUTER,
                "workspace": format!("workspaces/{COMPUTER}"),
                "space_id": null,
                "public_host": null,
                "token": "computer-token",
                "image": null,
            })
            .to_string(),
        )
    }

    fn start_request(computer: &str, epoch: u64, body: Option<&str>) -> HttpRequest<Body> {
        let request = HttpRequest::builder()
            .method(Method::POST)
            .uri(format!("/v1/workers/{computer}/start"))
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(neha::cluster::EPOCH_HEADER, epoch.to_string());
        match body {
            Some(body) => request.body(Body::from(body.to_owned())).unwrap(),
            None => request.body(Body::empty()).unwrap(),
        }
    }

    fn pressure_of(response: &Response) -> &str {
        response
            .headers()
            .get(neha::cluster::CAPACITY_PRESSURE_HEADER)
            .expect("the response carries the capacity pressure header")
            .to_str()
            .unwrap()
    }

    #[derive(Clone)]
    struct EngineContainer {
        id: String,
        computer: String,
        running: bool,
    }

    /// A tiny stateful Docker engine: two containers per test Computer, with
    /// the inspect, start, stop, and delete calls the start/stop routes use.
    #[derive(Default)]
    struct TestEngine {
        containers: Vec<EngineContainer>,
    }

    impl TestEngine {
        fn with_computers(computers: &[&str]) -> Self {
            Self {
                containers: computers
                    .iter()
                    .enumerate()
                    .map(|(index, computer)| EngineContainer {
                        id: format!("container-{index}"),
                        computer: (*computer).to_owned(),
                        running: false,
                    })
                    .collect(),
            }
        }

        fn is_running(&self, computer: &str) -> bool {
            self.containers
                .iter()
                .any(|container| container.computer == computer && container.running)
        }

        fn handle(&mut self, request: &DockerRequest) -> Result<Value, DockerError> {
            let path = request.path.as_str();
            if let Some(name) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/json"))
            {
                let computer = name.strip_prefix("neha-worker-");
                let Some(container) = computer.and_then(|computer| {
                    self.containers
                        .iter()
                        .find(|container| container.computer == computer)
                }) else {
                    return Err(DockerError::http(request, 404, "no such container"));
                };
                return Ok(json!({
                    "Id": container.id,
                    "Name": format!("/neha-worker-{}", container.computer),
                    "Image": "image-sha",
                    "Config": {
                        "Image": "neha-worker:test",
                        "Labels": {
                            "neha.worker": "1",
                            "neha.computer": container.computer,
                            "neha.local.supervisor": "1",
                        },
                    },
                    "State": {"Running": container.running},
                }));
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/start"))
            {
                let container = self
                    .containers
                    .iter_mut()
                    .find(|container| container.id == id)
                    .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
                container.running = true;
                return Ok(Value::Null);
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/stop?t=3"))
            {
                let container = self
                    .containers
                    .iter_mut()
                    .find(|container| container.id == id)
                    .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
                container.running = false;
                return Ok(Value::Null);
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("?force=1"))
            {
                let before = self.containers.len();
                self.containers.retain(|container| container.id != id);
                return if self.containers.len() == before {
                    Err(DockerError::http(request, 404, "no such container"))
                } else {
                    Ok(Value::Null)
                };
            }
            if path.starts_with("/containers/json") {
                return Ok(Value::Array(
                    self.containers
                        .iter()
                        .map(|container| {
                            json!({
                                "Id": container.id,
                                "Labels": {
                                    "neha.worker": "1",
                                    "neha.computer": container.computer,
                                    "neha.local.supervisor": "1",
                                },
                                "State": if container.running { "running" } else { "exited" },
                            })
                        })
                        .collect(),
                ));
            }
            if path.starts_with("/volumes/") {
                return Err(DockerError::http(request, 404, "no such volume"));
            }
            Err(DockerError::http(request, 500, "unexpected request"))
        }
    }

    fn engine_app(
        max_active: Option<usize>,
        max_queue: Option<usize>,
        computers: &[&str],
    ) -> (Router, Arc<FakeDocker>, Arc<Mutex<TestEngine>>) {
        let engine = Arc::new(Mutex::new(TestEngine::with_computers(computers)));
        let handler_engine = std::sync::Arc::clone(&engine);
        let (supervisor, docker, _) = supervisor_with_limits(
            Box::new(move |request| handler_engine.lock().unwrap().handle(request)),
            max_active,
            max_queue,
        );
        let app = router(Arc::new(AppState::new(supervisor, TOKEN)));
        (app, docker, engine)
    }

    #[tokio::test]
    async fn health_is_public_and_everything_else_needs_the_token() {
        let (app, _, _) = app(true);
        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_text(response).await, r#"{"ok":true}"#);

        // When Docker ping fails, /healthz reports 503 rather than a false 200.
        struct FailingPingDocker;
        impl Docker for FailingPingDocker {
            fn call<'a>(
                &'a self,
                _request: DockerRequest,
            ) -> BoxFuture<'a, Result<Value, DockerError>> {
                Box::pin(async { Ok(Value::Null) })
            }
            fn stream<'a>(
                &'a self,
                _request: DockerRequest,
            ) -> BoxFuture<'a, Result<(), DockerError>> {
                Box::pin(async { Ok(()) })
            }
            fn ping<'a>(&'a self) -> BoxFuture<'a, Result<(), DockerError>> {
                Box::pin(async { Err(DockerError::transport("daemon unreachable")) })
            }
        }
        let unhealthy_supervisor = Arc::new(Supervisor::new(
            Arc::new(FailingPingDocker),
            Settings {
                mode: RuntimeMode::Local,
                image: "neha-worker:test".to_owned(),
                worker_bin: None,
                image_allowlist: neha::cluster::WorkerImageAllowlist::default(),
                pull_missing: false,
                storage: crate::config::StorageBackend::PerComputerVolume {
                    volume_prefix: "neha-local-ws".to_owned(),
                },
                network: "bridge".to_owned(),
                egress: None,
                extra_hosts: Vec::new(),
                bridge_port: 8790,
                space_url: None,
                public_host: None,
                resources: Resources::default(),
                max_active: None,
                max_queue: None,
            },
            Arc::new(std::sync::RwLock::new(None)),
        ));
        let unhealthy_app = router(Arc::new(AppState::new(unhealthy_supervisor, TOKEN)));
        let unhealthy = unhealthy_app
            .oneshot(
                HttpRequest::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unhealthy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_text(unhealthy).await.contains(r#""ok":false"#));

        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/v1/workers")
                    .header(header::AUTHORIZATION, "Bearer wrong")
                    .body(create_body())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
            json!({"error": "a Supervisor Bearer token is required"})
        );

        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/v1/workers")
                    .body(create_body())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "missing token header must be refused"
        );

        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/metrics")
                    .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/plain")),
            "the Supervisor metrics answer Prometheus text"
        );

        // Even if AppState is constructed with an empty token, `"Bearer "` is refused.
        let (sup, _, _) = supervisor(Box::new(created_handler));
        let empty_token_app = router(Arc::new(AppState::new(sup, "")));
        let response = empty_token_app
            .oneshot(
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/v1/workers")
                    .header(header::AUTHORIZATION, "Bearer ")
                    .body(create_body())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_create_before_registration_is_retryable() {
        let (app, _, _) = app(false);
        let request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/v1/workers")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header("x-neha-epoch", "7")
            .body(create_body())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers().get(header::RETRY_AFTER).unwrap(), "1");
        assert!(body_text(response).await.contains("has not registered"));

        // A malformed body stays a contract failure even before registration.
        let invalid = HttpRequest::builder()
            .method(Method::POST)
            .uri("/v1/workers")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(neha::cluster::EPOCH_HEADER, "0")
            .body(Body::from(
                json!({"computer": "nope", "workspace": "workspaces/x", "token": "t"}).to_string(),
            ))
            .unwrap();
        let response = app.oneshot(invalid).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn registration_then_create_returns_the_container() {
        let (app, supervisor, docker) = app(false);
        let registration = HttpRequest::builder()
            .method(Method::PUT)
            .uri("/v1/local-space")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::from(
                json!({"url": "http://host.docker.internal:8790", "host": "localhost:7337"})
                    .to_string(),
            ))
            .unwrap();
        let response = app.clone().oneshot(registration).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/v1/workers")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header("x-neha-epoch", "7")
            .body(create_body())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(body_text(response).await, r#"{"container":"container-id"}"#);
        assert_eq!(supervisor.last_epoch(), 7);
        let calls = &docker.calls.lock().unwrap();
        assert!(
            calls.iter().any(|call| call.path == "/volumes/create"),
            "the Workspace volume is created before the container"
        );
        assert!(
            calls
                .iter()
                .any(|call| call.path.contains("/containers/create?name=neha-worker-")),
            "the container is created with the Computer's name"
        );
    }

    #[tokio::test]
    async fn local_space_with_space_id_and_dot_localhost_host_is_retryable_then_created() {
        const SPACE: &str = "01a22339-d491-72c4-96c4-aa076e308e2f";
        let host = "neha-4b62d9ce7d98c7fc.localhost:7337";
        let create_for = |public_host: &str| {
            HttpRequest::builder()
                .method(Method::POST)
                .uri("/v1/workers")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header("x-neha-epoch", "1")
                .body(Body::from(
                    json!({
                        "computer": COMPUTER,
                        "space_id": SPACE,
                        "workspace": format!("spaces/{SPACE}/workspaces/{COMPUTER}"),
                        "public_host": public_host,
                        "token": "worker-token",
                    })
                    .to_string(),
                ))
                .unwrap()
        };

        let (app, _, docker) = app(false);
        // Before `PUT /v1/local-space`, an off-machine domain is still a 400,
        // while a valid Local Space `.localhost` host answers retryable 503.
        let off_machine = app
            .clone()
            .oneshot(create_for("evil.example"))
            .await
            .unwrap();
        assert_eq!(off_machine.status(), StatusCode::BAD_REQUEST);
        let before = app.clone().oneshot(create_for(host)).await.unwrap();
        assert_eq!(before.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(before.headers().get(header::RETRY_AFTER).unwrap(), "1");

        let registration = HttpRequest::builder()
            .method(Method::PUT)
            .uri("/v1/local-space")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::from(
                json!({"url": "http://host.docker.internal:8790", "host": host}).to_string(),
            ))
            .unwrap();
        let registered = app.clone().oneshot(registration).await.unwrap();
        assert_eq!(registered.status(), StatusCode::NO_CONTENT);

        let after = app.oneshot(create_for(host)).await.unwrap();
        assert_eq!(after.status(), StatusCode::CREATED);
        let create_body = docker
            .calls
            .lock()
            .unwrap()
            .iter()
            .find(|call| call.path.contains("/containers/create?name=neha-worker-"))
            .and_then(|call| call.body.clone())
            .expect("the created container payload");
        assert!(
            create_body["Env"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("NEHA_WORKER_HOST={host}")))
        );
    }

    #[tokio::test]
    async fn local_space_ip_loopback_registration_keeps_localhost_confinement() {
        const SPACE: &str = "01a22339-d491-72c4-96c4-aa076e308e2f";
        for registered_host in ["[::1]:7337", "127.0.0.1:7337"] {
            let (app, _, _) = app(false);
            let registration = HttpRequest::builder()
                .method(Method::PUT)
                .uri("/v1/local-space")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::from(
                    json!({"url": "http://host.docker.internal:8790", "host": registered_host})
                        .to_string(),
                ))
                .unwrap();
            let registered = app.clone().oneshot(registration).await.unwrap();
            assert_eq!(
                registered.status(),
                StatusCode::NO_CONTENT,
                "{registered_host}"
            );

            let make_req = |public_host: &str| {
                HttpRequest::builder()
                    .method(Method::POST)
                    .uri("/v1/workers")
                    .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                    .header("x-neha-epoch", "1")
                    .body(Body::from(
                        json!({
                            "computer": COMPUTER,
                            "space_id": SPACE,
                            "workspace": format!("spaces/{SPACE}/workspaces/{COMPUTER}"),
                            "public_host": public_host,
                            "token": "worker-token",
                        })
                        .to_string(),
                    ))
                    .unwrap()
            };

            for bad in ["[", "abc.[:7337", "abc.127.0.0.1:7337", "evil.example"] {
                let response = app.clone().oneshot(make_req(bad)).await.unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "registered={registered_host} bad={bad}"
                );
            }
            let valid = app
                .oneshot(make_req("neha-4b62d9ce7d98c7fc.localhost:7337"))
                .await
                .unwrap();
            assert_eq!(
                valid.status(),
                StatusCode::CREATED,
                "registered={registered_host}"
            );
        }
    }

    #[tokio::test]
    async fn invalid_requests_answer_four_hundred_with_the_contract_message() {
        let (app, _, _) = app(true);
        let bodies = [
            (
                "not json".to_owned(),
                "the request body is not a valid JSON object",
            ),
            (
                "[]".to_owned(),
                "the request body is not a valid JSON object",
            ),
            (
                json!({"computer": "nope", "workspace": "workspaces/x", "token": "t"}).to_string(),
                "computer is not an identifier",
            ),
            (
                json!({"computer": COMPUTER, "token": "t"}).to_string(),
                "workspace is required",
            ),
            (
                json!({"computer": COMPUTER, "workspace": format!("workspaces/{COMPUTER}")})
                    .to_string(),
                "token is required",
            ),
        ];
        for (body, message) in bodies {
            let request = HttpRequest::builder()
                .method(Method::POST)
                .uri("/v1/workers")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(neha::cluster::EPOCH_HEADER, "0")
                .body(Body::from(body.clone()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
            assert!(body_text(response).await.contains(message), "{body}");
        }

        // PUT /v1/local-space also refuses a positional JSON array.
        let array_register = HttpRequest::builder()
            .method(Method::PUT)
            .uri("/v1/local-space")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::from(
                json!(["http://host.docker.internal:8790", "localhost:7337"]).to_string(),
            ))
            .unwrap();
        let response = app.clone().oneshot(array_register).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(
            body_text(response)
                .await
                .contains("the request body is not a valid JSON object")
        );

        // Every create_worker case the shared fixture marks invalid is a 400.
        let fixture: Value = serde_json::from_str(neha::cluster::SUPERVISOR_CONTRACT_FIXTURE)
            .expect("the Supervisor contract fixture is JSON");
        let cases = fixture["create_worker"]
            .as_array()
            .expect("create_worker cases");
        for case in cases
            .iter()
            .filter(|case| !case["valid"].as_bool().unwrap())
        {
            let body = case["request"].to_string();
            let request = HttpRequest::builder()
                .method(Method::POST)
                .uri("/v1/workers")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(neha::cluster::EPOCH_HEADER, "0")
                .body(Body::from(body.clone()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "{}: {body}",
                case["name"]
            );
        }

        // A shared valid case creates a Worker through the same request path.
        let valid = cases
            .iter()
            .find(|case| case["valid"].as_bool().unwrap())
            .expect("a valid create_worker case");
        let request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/v1/workers")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(neha::cluster::EPOCH_HEADER, "0")
            .body(Body::from(valid["request"].to_string()))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED, "{}", valid["name"]);
    }

    #[tokio::test]
    async fn docker_failures_answer_five_hundred_and_two() {
        let (supervisor, _, _) = supervisor(Box::new(|request| {
            Err(DockerError::http(request, 500, "daemon down"))
        }));
        supervisor
            .register_space("http://host.docker.internal:8790", "localhost:7337")
            .unwrap();
        let app = router(Arc::new(AppState::new(supervisor, TOKEN)));
        let request = HttpRequest::builder()
            .method(Method::POST)
            .uri("/v1/workers")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(neha::cluster::EPOCH_HEADER, "0")
            .body(create_body())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert!(body_text(response).await.contains("daemon down"));
    }

    #[tokio::test]
    async fn a_failed_image_pull_answers_a_readable_failure_and_creates_nothing() {
        fn missing_image(request: &DockerRequest) -> Result<Value, DockerError> {
            if request.path.starts_with("/containers/") && request.path.ends_with("/json") {
                return Err(DockerError::http(request, 404, "no such container"));
            }
            if request.path.starts_with("/images/") && request.path.ends_with("/json") {
                return Err(DockerError::http(request, 404, "no such image"));
            }
            Err(DockerError::http(request, 500, "unexpected request"))
        }
        let (supervisor, docker, _) = supervisor_with_stream(
            Box::new(missing_image),
            Some(Box::new(|request| {
                Err(DockerError::stream(request, "manifest unknown"))
            })),
        );
        supervisor
            .register_space("http://host.docker.internal:8790", "localhost:7337")
            .unwrap();
        let app = router(Arc::new(AppState::new(supervisor, TOKEN)));
        // The first request starts the background pull and answers the wait;
        // once the fake stream reports its failure, the next answer is the
        // readable 502 the Space reports.
        let mut body = String::new();
        let mut failed = false;
        for _ in 0..100 {
            let request = HttpRequest::builder()
                .method(Method::POST)
                .uri("/v1/workers")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(neha::cluster::EPOCH_HEADER, "0")
                .body(create_body())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            body = body_text(response).await;
            if status == StatusCode::BAD_GATEWAY {
                failed = true;
                break;
            }
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert!(body.contains("image_pulling"), "{body}");
            tokio::task::yield_now().await;
        }
        assert!(failed, "the failed pull never answered 502: {body}");
        let failure: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(failure["code"], "image_pull_failed", "{failure}");
        assert!(
            failure["error"]
                .as_str()
                .is_some_and(|message| message.contains("manifest unknown")),
            "{failure}"
        );
        let calls = docker.calls.lock().unwrap();
        assert!(
            calls
                .iter()
                .any(|call| call.path.starts_with("/images/create")),
            "the image is pulled"
        );
        assert!(
            calls.iter().all(|call| !call.path.starts_with("/volumes/")),
            "a failed pull leaves no Workspace volume"
        );
        assert!(
            calls
                .iter()
                .all(|call| !call.path.starts_with("/containers/create")),
            "a failed pull leaves no container"
        );
    }

    #[tokio::test]
    async fn reset_and_delete_routes_keep_the_contract_shapes() {
        let (app, _, _) = app(true);
        let response = app
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/v1/workers/{COMPUTER}/reset"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
            json!({"state": "none", "generation": 0})
        );

        let response = app
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/v1/workers/{COMPUTER}/reset?space_id="),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
            json!({"state": "none", "generation": 0})
        );

        let response = app
            .clone()
            .oneshot(epoch_request(
                Method::DELETE,
                &format!("/v1/workers/{COMPUTER}"),
                0,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
            json!({"error": "not found"})
        );

        let response = app
            .clone()
            .oneshot(epoch_request(
                Method::DELETE,
                "/v1/spaces/01a22339-d491-72c4-96c4-aa076e308e2f/workers?keep_data=",
                0,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .oneshot(epoch_request(
                Method::DELETE,
                "/v1/spaces/01a22339-d491-72c4-96c4-aa076e308e2f/workers?keep_data=false",
                0,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn unknown_routes_are_a_bare_not_found() {
        let (app, _, _) = app(true);
        let response = app
            .clone()
            .oneshot(request(Method::GET, "/v1/unknown"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(body_text(response).await.is_empty());

        let response = app
            .oneshot(request(Method::GET, "/v1/workers"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn query_parsing_matches_the_supervisor_contract() {
        let (app, _, _) = app(true);
        let space = "01a22339-d491-72c4-96c4-aa076e308e2f";
        // Blank `space_id=` is treated as None; a valid UUID is accepted.
        for query in ["", "?space_id=", &format!("?space_id={space}")] {
            let response = app
                .clone()
                .oneshot(request(
                    Method::GET,
                    &format!("/v1/workers/{COMPUTER}/reset{query}"),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{query}");
        }
        for query in [
            "?space_id=nope",
            "?space_id=%ff",
            "?space_id=%2",
            "?space_id=%zz",
        ] {
            let response = app
                .clone()
                .oneshot(request(
                    Method::GET,
                    &format!("/v1/workers/{COMPUTER}/reset{query}"),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        }
        for query in ["", "?keep_data=true", "?keep_data=false"] {
            let response = app
                .clone()
                .oneshot(epoch_request(
                    Method::DELETE,
                    &format!("/v1/spaces/{space}/workers{query}"),
                    0,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT, "{query}");
        }
        for query in [
            "?keep_data=",
            "?keep_data=true&keep_data=false",
            "?keep_data=1",
            "?keep_data=%ff",
        ] {
            let response = app
                .clone()
                .oneshot(epoch_request(
                    Method::DELETE,
                    &format!("/v1/spaces/{space}/workers{query}"),
                    0,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        }
    }

    #[tokio::test]
    async fn worker_mutations_require_valid_epoch_and_enforce_it_per_space() {
        let (app, supervisor, docker) = app(true);
        let space_a = "01a22339-d491-72c4-96c4-aa076e308e2f";
        let space_b = "01a22339-d491-72c4-96c4-aa076e308e31";
        let computer_b = "01a22339-d491-72c4-96c4-aa076e308e32";

        // Every Worker mutation route requires X-Neha-Epoch.
        for (method, path, body) in [
            (Method::POST, "/v1/workers".to_owned(), create_body()),
            (
                Method::POST,
                format!("/v1/workers/{COMPUTER}/archive"),
                Body::empty(),
            ),
            (
                Method::DELETE,
                format!("/v1/workers/{COMPUTER}/archive?generation=1"),
                Body::empty(),
            ),
            (
                Method::POST,
                format!("/v1/workers/{COMPUTER}/restore"),
                Body::empty(),
            ),
            (
                Method::POST,
                format!("/v1/workers/{COMPUTER}/start"),
                Body::empty(),
            ),
            (
                Method::POST,
                format!("/v1/workers/{COMPUTER}/stop"),
                Body::empty(),
            ),
            (
                Method::POST,
                format!("/v1/workers/{COMPUTER}/reset"),
                Body::empty(),
            ),
            (
                Method::DELETE,
                format!("/v1/workers/{COMPUTER}"),
                Body::empty(),
            ),
            (
                Method::DELETE,
                format!("/v1/spaces/{space_a}/workers"),
                Body::empty(),
            ),
        ] {
            let req = HttpRequest::builder()
                .method(method.clone())
                .uri(&path)
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(body)
                .unwrap();
            let response = app.clone().oneshot(req).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "{method} {path} without X-Neha-Epoch must return 400"
            );
            assert_eq!(
                serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
                json!({"error": "X-Neha-Epoch is required"})
            );
        }

        // Malformed X-Neha-Epoch values return 400 with the matching messages.
        for (raw, expected) in [
            (
                HeaderValue::from_bytes(b"\xff").unwrap(),
                "X-Neha-Epoch is not valid",
            ),
            (HeaderValue::from_static("abc"), "X-Neha-Epoch is not a u64"),
            (HeaderValue::from_static("-1"), "X-Neha-Epoch is not a u64"),
        ] {
            let req = HttpRequest::builder()
                .method(Method::POST)
                .uri("/v1/workers")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(neha::cluster::EPOCH_HEADER, raw)
                .body(create_body())
                .unwrap();
            let response = app.clone().oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(
                serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
                json!({"error": expected})
            );
        }

        // Space A advances to epoch 5.
        let create_for = |computer: &str, space_id: &str, epoch: u64| {
            HttpRequest::builder()
                .method(Method::POST)
                .uri("/v1/workers")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(neha::cluster::EPOCH_HEADER, epoch.to_string())
                .body(Body::from(
                    json!({
                        "computer": computer,
                        "workspace": format!("spaces/{space_id}/workspaces/{computer}"),
                        "space_id": space_id,
                        "token": "computer-token",
                    })
                    .to_string(),
                ))
                .unwrap()
        };
        let response = app
            .clone()
            .oneshot(create_for(COMPUTER, space_a, 5))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(supervisor.last_epoch(), 5);

        // Stale epoch 4 for Space A is rejected with 409 before hitting Docker.
        let calls_before = docker.calls.lock().unwrap().len();
        let stale = app
            .clone()
            .oneshot(epoch_request(
                Method::DELETE,
                &format!("/v1/spaces/{space_a}/workers"),
                4,
            ))
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(stale).await).unwrap(),
            json!({"error": "epoch 4 is older than the recorded epoch 5"})
        );
        assert_eq!(docker.calls.lock().unwrap().len(), calls_before);

        // Independent Space B succeeds at epoch 1 despite Space A being at 5.
        let response = app
            .clone()
            .oneshot(create_for(computer_b, space_b, 1))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(supervisor.last_epoch(), 5);

        // Space B now rejects stale epoch 0 against its own high-water mark.
        let stale_b = app
            .oneshot(epoch_request(
                Method::DELETE,
                &format!("/v1/spaces/{space_b}/workers"),
                0,
            ))
            .await
            .unwrap();
        assert_eq!(stale_b.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn unauthenticated_requests_answer_401_before_routing() {
        let (app, _, _) = app(true);
        let archive = format!("/v1/workers/{COMPUTER}/archive");
        let restore = format!("/v1/workers/{COMPUTER}/restore");
        for (method, path) in [
            (Method::GET, "/v1/unknown"),
            (Method::GET, "/v1/workers"),
            (Method::GET, archive.as_str()),
            (Method::POST, archive.as_str()),
            (Method::DELETE, archive.as_str()),
            (Method::GET, restore.as_str()),
            (Method::POST, restore.as_str()),
            (Method::POST, "/healthz"),
            (Method::PUT, "/v1/local-space"),
            (
                Method::DELETE,
                "/v1/spaces/01a22339-d491-72c4-96c4-aa076e308e2f/workers",
            ),
            (
                Method::DELETE,
                "/v1/spaces/01a22339-d491-72c4-96c4-aa076e308e2f/workers/extra",
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method(method.clone())
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path} must require auth before routing"
            );
            assert_eq!(
                serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
                json!({"error": "a Supervisor Bearer token is required"})
            );
        }
    }

    #[tokio::test]
    async fn invalid_utf8_query_and_invalid_batch_delete_paths_answer_400_or_404() {
        let (app, _, docker) = app(true);
        let space = "01a22339-d491-72c4-96c4-aa076e308e2f";
        for (method, path) in [
            (Method::POST, format!("/v1/workers/{COMPUTER}/archive")),
            (Method::POST, format!("/v1/workers/{COMPUTER}/restore")),
            (
                Method::DELETE,
                format!("/v1/workers/{COMPUTER}/archive?generation=0"),
            ),
            (
                Method::DELETE,
                format!("/v1/workers/{COMPUTER}/archive?generation=1&force=true"),
            ),
            (
                Method::GET,
                format!("/v1/workers/{COMPUTER}/reset?space_id=%ff"),
            ),
            (
                Method::POST,
                format!("/v1/workers/{COMPUTER}/start?space_id=%ff"),
            ),
            (
                Method::DELETE,
                format!("/v1/workers/{COMPUTER}?space_id=%ff"),
            ),
            (
                Method::DELETE,
                format!("/v1/spaces/{space}/workers?keep_data=%ff"),
            ),
            (
                Method::DELETE,
                format!("/v1/spaces/{space}/workers?keep_data=true&keep_data=false"),
            ),
            (
                Method::DELETE,
                format!("/v1/spaces/{space}/workers?keep_data=maybe"),
            ),
            (Method::POST, "/v1/workers/%2e%2e/reset".to_owned()),
            (Method::DELETE, "/v1/spaces/%2e%2e/workers".to_owned()),
            (
                Method::DELETE,
                format!("/v1/spaces/{}/workers", &space[..space.len() - 1]),
            ),
            (
                Method::DELETE,
                format!("/v1/spaces/{}/workers", space.to_uppercase()),
            ),
        ] {
            let req = if method == Method::GET {
                request(method.clone(), &path)
            } else {
                epoch_request(method.clone(), &path, 0)
            };
            let response = app.clone().oneshot(req).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "{method} {path} must return 400"
            );
        }
        let extra = app
            .clone()
            .oneshot(request(
                Method::DELETE,
                &format!("/v1/spaces/{space}/workers/extra"),
            ))
            .await
            .unwrap();
        assert_eq!(extra.status(), StatusCode::NOT_FOUND);
        assert!(docker.calls.lock().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn standalone_router_omits_local_space_and_accepts_create_and_reset_bodies() {
        let host_data = tempfile::TempDir::new().unwrap();
        let workspaces = tempfile::TempDir::new().unwrap();
        let spaces = tempfile::TempDir::new().unwrap();
        let docker = Arc::new(FakeDocker {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(created_handler),
            stream_handler: None,
        });
        let settings = Settings {
            mode: RuntimeMode::Standalone,
            image: "neha-worker:dev".to_owned(),
            worker_bin: None,
            image_allowlist: neha::cluster::WorkerImageAllowlist::default(),
            pull_missing: false,
            storage: crate::config::StorageBackend::HostBind {
                host_data_dir: host_data.path().to_path_buf(),
                workspaces_dir: workspaces.path().to_path_buf(),
                spaces_dir: spaces.path().to_path_buf(),
            },
            network: "neha-workers".to_owned(),
            egress: Some(crate::config::EgressMode::Auto),
            extra_hosts: Vec::new(),
            bridge_port: 0,
            space_url: Some("http://space:7337".to_owned()),
            public_host: Some("neha.example.com".to_owned()),
            resources: Resources::default(),
            max_active: None,
            max_queue: None,
        };
        let sup = Arc::new(Supervisor::new(
            docker,
            settings,
            Arc::new(std::sync::RwLock::new(None)),
        ));
        let app = router(Arc::new(AppState::new(sup, TOKEN)));

        // PUT /v1/local-space is absent in Standalone mode.
        let put_local = HttpRequest::builder()
            .method(Method::PUT)
            .uri("/v1/local-space")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::from(
                json!({"url": "http://host.docker.internal:8790", "host": "localhost:7337"})
                    .to_string(),
            ))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(put_local).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );

        // POST /v1/workers succeeds immediately without registration.
        let create = HttpRequest::builder()
            .method(Method::POST)
            .uri("/v1/workers")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(neha::cluster::EPOCH_HEADER, "0")
            .body(create_body())
            .unwrap();
        let response = app.clone().oneshot(create).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(body_text(response).await, r#"{"container":"container-id"}"#);

        // POST /v1/workers/{id}/reset accepts both empty body and `{}`.
        for (expected_gen, body) in [(1_u64, Body::empty()), (2_u64, Body::from("{}"))] {
            let reset = HttpRequest::builder()
                .method(Method::POST)
                .uri(format!("/v1/workers/{COMPUTER}/reset"))
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .header(neha::cluster::EPOCH_HEADER, "0")
                .body(body)
                .unwrap();
            let response = app.clone().oneshot(reset).await.unwrap();
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            assert_eq!(
                serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
                json!({"generation": expected_gen})
            );
        }

        // DELETE /v1/spaces/{id}/workers without query defaults to keep_data=true.
        let space = "01a22339-d491-72c4-96c4-aa076e308e2f";
        let space_ws = spaces.path().join(space).join("workspaces");
        std::fs::create_dir_all(&space_ws).unwrap();
        std::fs::write(space_ws.join("sentinel.txt"), "keep").unwrap();
        let response = app
            .clone()
            .oneshot(epoch_request(
                Method::DELETE,
                &format!("/v1/spaces/{space}/workers"),
                0,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(space_ws.join("sentinel.txt")).unwrap(),
            "keep"
        );
    }

    #[tokio::test]
    async fn a_full_limit_queues_a_new_client_and_promotes_it_after_stop() {
        let (app, _, engine) = engine_app(Some(1), Some(4), &[COMPUTER, OTHER]);
        let response = app
            .clone()
            .oneshot(start_request(COMPUTER, 0, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(pressure_of(&response), "full");

        let response = app
            .clone()
            .oneshot(start_request(
                OTHER,
                0,
                Some(r#"{"priority":"interactive","fair_key":"owner","future_field":true}"#),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(pressure_of(&response), "full");
        let queued: StartWorkerResponse = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(
            queued,
            StartWorkerResponse {
                status: StartWorkerStatus::Queued,
                retry_after_ms: 2_000,
                pressure: CapacityPressure::Full,
                reason: Some("capacity_limit".to_owned()),
            }
        );
        assert!(!engine.lock().unwrap().is_running(OTHER));

        // Stopping the active Worker promotes the waiter into a reservation;
        // its Space's next poll claims the slot.
        let response = app
            .clone()
            .oneshot(epoch_request(
                Method::POST,
                &format!("/v1/workers/{COMPUTER}/stop"),
                0,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!engine.lock().unwrap().is_running(COMPUTER));

        let response = app
            .clone()
            .oneshot(start_request(OTHER, 0, Some(r#"{"fair_key":"owner"}"#)))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(pressure_of(&response), "full");
        assert!(engine.lock().unwrap().is_running(OTHER));
    }

    #[tokio::test]
    async fn a_full_limit_answers_a_legacy_start_with_retryable_503() {
        let (app, _, engine) = engine_app(Some(1), Some(4), &[COMPUTER, OTHER]);
        let response = app
            .clone()
            .oneshot(start_request(COMPUTER, 0, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = app
            .clone()
            .oneshot(start_request(OTHER, 0, None))
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "a legacy Space must never mistake a queued start for success"
        );
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("2")
        );
        let value: Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert!(
            value.get("error").and_then(Value::as_str).is_some(),
            "{value}"
        );
        assert_ne!(
            value.get("code").and_then(Value::as_str),
            Some("capacity_exhausted"),
            "{value}"
        );
        assert!(!engine.lock().unwrap().is_running(OTHER));
    }

    #[tokio::test]
    async fn a_full_queue_refuses_new_and_legacy_starts_with_capacity_exhausted() {
        let (app, _, engine) = engine_app(Some(1), Some(1), &[COMPUTER, OTHER, THIRD]);
        let response = app
            .clone()
            .oneshot(start_request(COMPUTER, 0, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = app
            .clone()
            .oneshot(start_request(OTHER, 0, Some("{}")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);

        for body in [Some("{}"), None] {
            let response = app
                .clone()
                .oneshot(start_request(THIRD, 0, body))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers().get(header::RETRY_AFTER), None);
            let value: Value = serde_json::from_str(&body_text(response).await).unwrap();
            assert_eq!(
                value,
                json!({
                    "code": "capacity_exhausted",
                    "error": "hosted compute queue is full",
                })
            );
        }
        assert!(!engine.lock().unwrap().is_running(THIRD));
    }

    #[tokio::test]
    async fn capacity_endpoint_requires_a_bearer_token_and_no_epoch() {
        let (app, _, _) = engine_app(Some(1), Some(4), &[COMPUTER]);
        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method(Method::GET)
                    .uri("/v1/capacity")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            serde_json::from_str::<Value>(&body_text(response).await).unwrap(),
            json!({"error": "a Supervisor Bearer token is required"})
        );

        let response = app
            .clone()
            .oneshot(request(Method::GET, "/v1/capacity"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let snapshot: CapacitySnapshot = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(
            snapshot,
            CapacitySnapshot {
                active: 0,
                limit: Some(1),
                queued: 0,
                pressure: CapacityPressure::Normal,
            }
        );
    }

    #[tokio::test]
    async fn capacity_reports_active_limit_queued_queue_and_pressure() {
        let (app, _, _) = engine_app(
            Some(5),
            Some(4),
            &[COMPUTER, OTHER, THIRD, FOURTH, FIFTH, SIXTH],
        );
        let snapshot = |app: Router| async move {
            let response = app
                .oneshot(request(Method::GET, "/v1/capacity"))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            serde_json::from_str::<CapacitySnapshot>(&body_text(response).await).unwrap()
        };

        assert_eq!(
            snapshot(app.clone()).await,
            CapacitySnapshot {
                active: 0,
                limit: Some(5),
                queued: 0,
                pressure: CapacityPressure::Normal,
            }
        );
        for (computer, expected_header) in [
            (COMPUTER, "normal"),
            (OTHER, "normal"),
            (THIRD, "normal"),
            (FOURTH, "high"),
        ] {
            let response = app
                .clone()
                .oneshot(start_request(computer, 0, None))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT, "{computer}");
            assert_eq!(pressure_of(&response), expected_header, "{computer}");
        }
        assert_eq!(
            snapshot(app.clone()).await,
            CapacitySnapshot {
                active: 4,
                limit: Some(5),
                queued: 0,
                pressure: CapacityPressure::High,
            }
        );

        let response = app
            .clone()
            .oneshot(start_request(FIFTH, 0, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(pressure_of(&response), "full");
        let response = app
            .clone()
            .oneshot(start_request(
                SIXTH,
                0,
                Some(r#"{"priority":"unattended","fair_key":"owner","queued_since_ms":1}"#),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(pressure_of(&response), "full");
        assert_eq!(
            snapshot(app).await,
            CapacitySnapshot {
                active: 5,
                limit: Some(5),
                queued: 1,
                pressure: CapacityPressure::Full,
            }
        );
    }

    #[tokio::test]
    async fn start_request_bodies_are_validated_and_unknown_fields_stay_accepted() {
        let (app, _, _) = app(true);
        let long_fair_key = format!(r#"{{"fair_key":"{}"}}"#, "x".repeat(129));
        for (body, message) in [
            ("not json", "not a valid JSON object"),
            ("[]", "not a valid JSON object"),
            (r#"{"priority":"urgent"}"#, "not a valid JSON object"),
            (r#"{"fair_key":""}"#, "fair_key"),
            (long_fair_key.as_str(), "fair_key"),
        ] {
            let response = app
                .clone()
                .oneshot(start_request(COMPUTER, 0, Some(body)))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
            let text = body_text(response).await;
            assert!(text.contains(message), "{body}: {text}");
        }
    }

    #[tokio::test]
    async fn the_metrics_scrape_refreshes_the_capacity_gauges() {
        let (app, _, _) = engine_app(Some(2), Some(16), &[COMPUTER, OTHER, THIRD]);
        for computer in [COMPUTER, OTHER] {
            let response = app
                .clone()
                .oneshot(start_request(computer, 0, None))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT, "{computer}");
        }
        // The queued start does not refresh the gauges itself; only the scrape
        // publishing the live snapshot can show the waiting Worker.
        let response = app
            .clone()
            .oneshot(start_request(
                THIRD,
                0,
                Some(r#"{"priority":"interactive","fair_key":"owner-a"}"#),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert_eq!(pressure_of(&response), "full");

        // Several unit-test Supervisors share this process-wide Prometheus
        // registry. A scrape can therefore observe another test's capacity
        // update; retry until this Supervisor's refresh is the one rendered.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut attempt = 0u32;
        loop {
            let response = app
                .clone()
                .oneshot(request(Method::GET, "/metrics"))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let last = body_text(response).await;
            let expected = [
                "neha_supervisor_workers_active 2",
                "neha_supervisor_workers_limit 2",
                "neha_supervisor_queue_depth{priority=\"interactive\"} 1",
                "neha_supervisor_queue_depth{priority=\"unattended\"} 0",
            ];
            if expected.iter().all(|line| last.contains(line)) {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "the scrape did not publish the refreshed capacity and queue gauges: {last}"
                );
            }
            attempt += 1;
            if attempt < 8 {
                tokio::task::yield_now().await;
            } else {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }
}
