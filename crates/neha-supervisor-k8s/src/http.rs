//! HTTP routing, authentication, and request validation.

//! `/healthz` is public. Every other route requires the shared Bearer token and
//! every mutating route requires `X-Neha-Epoch`; a missing or malformed epoch is
//! a `400`, while an epoch older than durable state is a `409`. Reset status is
//! read-only and therefore needs no epoch. Ports and Space addresses accept
//! ASCII digits and letters only; Unicode decimal digits are rejected.

use std::collections::HashMap;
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
use serde::de::DeserializeOwned;
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::error::Error;
use crate::protocol::{CreateWorkerRequest, SpaceWorkersQuery, WorkerQuery};
use crate::supervisor::{REQUEST_BUDGET, Supervisor};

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
            if self.len() == 0 {
                return 0;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return self.abort_and_await().await;
            }
            tokio::select! {
                _ = changed => {}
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

/// Builds the Supervisor HTTP router.
pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        .route("/v1/workers", post(create_worker))
        .route("/v1/workers/{computer}/start", post(start_worker))
        .route("/v1/workers/{computer}/stop", post(stop_worker))
        .route(
            "/v1/workers/{computer}/reset",
            get(reset_status).post(reset_worker),
        )
        .route("/v1/workers/{computer}", delete(delete_worker))
        .route(
            "/v1/spaces/{space_id}/workers",
            delete(delete_space_workers),
        )
        .layer(from_fn_with_state(Arc::clone(&state), authorize));
    Router::new()
        .route("/healthz", get(health))
        .merge(protected)
        .with_state(state)
}

async fn health() -> Response {
    Json(json!({ "ok": true })).into_response()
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
    let computer = identifier(&request.computer, "computer")?;
    let space_id = request
        .space_id
        .as_deref()
        .map(|value| identifier(value, "space_id"))
        .transpose()?;
    let expected_workspace = match &space_id {
        Some(space_id) => format!("spaces/{space_id}/workspaces/{computer}"),
        None => format!("workspaces/{computer}"),
    };
    if request.workspace != expected_workspace {
        return Err(Error::BadRequest(
            "workspace does not match the Computer".to_owned(),
        ));
    }
    if let Some(public_host) = &request.public_host {
        validate_public_host(
            public_host,
            space_id.as_deref(),
            state.supervisor.public_base(),
        )?;
    }
    if request.token.is_empty() {
        return Err(Error::BadRequest("token is required".to_owned()));
    }
    if request
        .image
        .as_deref()
        .is_some_and(|image| image.trim().is_empty())
    {
        return Err(Error::BadRequest("image must not be empty".to_owned()));
    }
    let location = format!(
        "computer={computer} space={}",
        space_id.as_deref().unwrap_or("-")
    );
    let request = CreateWorkerRequest {
        computer,
        workspace: request.workspace,
        space_id,
        public_host: request.public_host,
        token: request.token,
        image: request.image,
    };
    let supervisor = Arc::clone(&state.supervisor);
    spawn_operation(&state, "create", location, async move {
        let response = supervisor.create_worker(request, epoch).await?;
        Ok((StatusCode::CREATED, Json(response)).into_response())
    })
    .await
}

async fn start_worker(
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
        "start",
        format!(
            "computer={computer} space={}",
            space_id.as_deref().unwrap_or("-")
        ),
        async move {
            supervisor
                .start_worker(&computer, space_id.as_deref(), epoch)
                .await?;
            Ok(StatusCode::NO_CONTENT.into_response())
        },
    )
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
                Json(json!({ "generation": generation })),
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
    let status = state
        .supervisor
        .reset_status(&computer, space_id.as_deref())
        .await?;
    Ok(Json(status).into_response())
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
        .get("x-neha-epoch")
        .ok_or_else(|| Error::BadRequest("X-Neha-Epoch is required".to_owned()))?;
    let value = value
        .to_str()
        .map_err(|_| Error::BadRequest("X-Neha-Epoch is not valid".to_owned()))?;
    value
        .parse::<u64>()
        .map_err(|_| Error::BadRequest("X-Neha-Epoch is not a u64".to_owned()))
}

fn request_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body)
        .map_err(|_| Error::BadRequest("the request body is not a valid JSON object".to_owned()))
}

fn identifier(value: &str, field: &str) -> Result<String, Error> {
    let parsed = Uuid::parse_str(value)
        .map_err(|_| Error::BadRequest(format!("{field} is not an identifier")))?;
    if parsed.to_string() != value {
        return Err(Error::BadRequest(format!(
            "{field} is not a canonical identifier"
        )));
    }
    Ok(parsed.to_string())
}

fn validate_public_host(
    value: &str,
    space_id: Option<&str>,
    public_base: Option<&str>,
) -> Result<(), Error> {
    if value.is_empty() || value.contains('/') || value.contains(' ') {
        return Err(Error::BadRequest("public_host is not a host".to_owned()));
    }
    let (hostname, port) = match value.split_once(':') {
        Some((hostname, port)) => (hostname, Some(port)),
        None => (value, None),
    };
    let hostname = hostname.to_ascii_lowercase();
    if hostname.is_empty()
        || port.is_some_and(|port| {
            port.is_empty()
                || !port.bytes().all(|byte| byte.is_ascii_digit())
                || !port
                    .parse::<u64>()
                    .is_ok_and(|port| (1..65_536).contains(&port))
        })
    {
        return Err(Error::BadRequest("public_host is not a host".to_owned()));
    }
    if space_id.is_some() {
        let public_base = public_base
            .map(|domain| domain.split_once(':').map_or(domain, |(host, _)| host))
            .map(str::to_ascii_lowercase)
            .filter(|domain| !domain.is_empty());
        let address = match public_base {
            // A SingleOrigin deployment serves the Space on the bare public
            // base, which a single-label Space address cannot spell.
            Some(domain) if hostname == domain => None,
            Some(domain) => {
                let suffix = format!(".{domain}");
                if !hostname.ends_with(&suffix) {
                    return Err(Error::BadRequest(
                        "public_host leaves the deployment domain".to_owned(),
                    ));
                }
                Some(
                    hostname
                        .strip_suffix(&suffix)
                        .expect("the suffix was checked"),
                )
            }
            None => Some(hostname.as_str()),
        };
        // The bare public base is not a Space address; every other hosted
        // Host must name its Space in a single label.
        if let Some(address) = address
            && !valid_space_address(address)
        {
            return Err(Error::BadRequest(
                "public_host is not a Space address".to_owned(),
            ));
        }
    }
    Ok(())
}

fn valid_space_address(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 48
        || !bytes[0].is_ascii_alphanumeric()
        || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
    {
        return false;
    }
    bytes.len() == 1 || bytes.len() >= 3
}

fn query_error(error: axum::extract::rejection::QueryRejection) -> Error {
    Error::BadRequest(format!("the query string is invalid: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
