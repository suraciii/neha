//! Protocol-level composable fake Worker Supervisor for tests.
//!
//! Covers the Supervisor HTTP surface (`/v1/workers`, worker actions, worker
//! deletion, reset polling, Space batch worker deletion, and optional archive
//! / restore transfer endpoints), recording every request's path, headers,
//! epoch, query, and JSON body while aborting its server task on drop.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{delete, post};
use axum::{Json, Router};
use neha::id::Id;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::WorkerConfig;

/// Boxed future returned by composable [`FakeSupervisor`] route handlers.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// One HTTP request observed by [`FakeSupervisor`].
#[derive(Clone, Debug)]
pub struct RecordedCall {
    /// HTTP method (`POST`, `GET`, `DELETE`).
    pub method: String,
    /// Request path (for example `/v1/workers`).
    pub path: String,
    /// `Authorization` header value, or empty when absent.
    pub authorization: String,
    /// `x-neha-epoch` header value, or empty when absent.
    pub epoch: String,
    /// Raw URI query string, or empty when absent.
    pub query: String,
    /// Parsed JSON body for requests that carry one.
    pub body: Option<Value>,
}

/// Request context passed to a custom `POST /v1/workers` handler.
#[derive(Clone, Debug)]
pub struct CreateCall {
    /// Incoming HTTP headers.
    pub headers: HeaderMap,
    /// Parsed JSON create body.
    pub body: Value,
}

/// Request context passed to a custom `POST /v1/workers/{computer}/{action}` handler.
#[derive(Clone, Debug)]
pub struct ActionCall {
    /// Target Computer id path parameter.
    pub computer: String,
    /// Action path parameter (`start`, `stop`, ...).
    pub action: String,
    /// Incoming HTTP headers.
    pub headers: HeaderMap,
    /// Raw query string.
    pub query: String,
}

/// Request context passed to worker-scoped handlers (`DELETE /v1/workers/{computer}`,
/// reset GET/POST, archive/restore GET).
#[derive(Clone, Debug)]
pub struct WorkerCall {
    /// Target Computer id path parameter.
    pub computer: String,
    /// Incoming HTTP headers.
    pub headers: HeaderMap,
    /// Raw query string.
    pub query: String,
}

/// Request context passed to `DELETE /v1/spaces/{space_id}/workers`.
#[derive(Clone, Debug)]
pub struct SpaceCall {
    /// Target Space id path parameter.
    pub space_id: String,
    /// Incoming HTTP headers.
    pub headers: HeaderMap,
    /// Raw query string.
    pub query: String,
}

/// Request context passed to transfer POST handlers (`archive` / `restore`).
#[derive(Clone, Debug)]
pub struct TransferPostCall {
    /// Target Computer id path parameter.
    pub computer: String,
    /// Incoming HTTP headers.
    pub headers: HeaderMap,
    /// Raw query string.
    pub query: String,
    /// Parsed JSON transfer body.
    pub body: Value,
}

type CreateHandler = Arc<dyn Fn(CreateCall) -> BoxFuture<Response> + Send + Sync>;
type ActionHandler = Arc<dyn Fn(ActionCall) -> BoxFuture<Response> + Send + Sync>;
type WorkerHandler = Arc<dyn Fn(WorkerCall) -> BoxFuture<Response> + Send + Sync>;
type SpaceHandler = Arc<dyn Fn(SpaceCall) -> BoxFuture<Response> + Send + Sync>;
type TransferPostHandler = Arc<dyn Fn(TransferPostCall) -> BoxFuture<Response> + Send + Sync>;

#[derive(Clone, Default)]
struct Handlers {
    on_create: Option<CreateHandler>,
    on_action: Option<ActionHandler>,
    on_delete_worker: Option<WorkerHandler>,
    on_delete_space_workers: Option<SpaceHandler>,
    on_reset_post: Option<WorkerHandler>,
    on_reset_get: Option<WorkerHandler>,
    on_archive_post: Option<TransferPostHandler>,
    on_archive_get: Option<WorkerHandler>,
    on_archive_delete: Option<WorkerHandler>,
    on_restore_post: Option<TransferPostHandler>,
    on_restore_get: Option<WorkerHandler>,
}

#[derive(Clone)]
struct SupervisorState {
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    changed: Arc<Notify>,
    reset_generation: Arc<AtomicU64>,
    handlers: Handlers,
}

impl SupervisorState {
    fn record(
        &self,
        method: &str,
        path: String,
        headers: &HeaderMap,
        query: String,
        body: Option<Value>,
    ) {
        self.calls.lock().unwrap().push(RecordedCall {
            method: method.to_owned(),
            path,
            authorization: header_str(headers, "authorization"),
            epoch: header_str(headers, neha::cluster::EPOCH_HEADER),
            query,
            body,
        });
        self.changed.notify_waiters();
    }
}

fn header_str(headers: &HeaderMap, name: &str) -> String {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

/// Builder for a composable [`FakeSupervisor`].
#[derive(Default)]
pub struct FakeSupervisorBuilder {
    handlers: Handlers,
}

impl FakeSupervisorBuilder {
    /// Overrides `POST /v1/workers`.
    #[must_use]
    pub fn on_create<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(CreateCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_create = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `POST /v1/workers/{computer}/{action}` (except `reset`,
    /// `archive`, and `restore`, which have dedicated routes).
    #[must_use]
    pub fn on_action<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(ActionCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_action = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `DELETE /v1/workers/{computer}`.
    #[must_use]
    pub fn on_delete_worker<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(WorkerCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_delete_worker = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `DELETE /v1/spaces/{space_id}/workers`.
    #[must_use]
    pub fn on_delete_space_workers<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(SpaceCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_delete_space_workers = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `POST /v1/workers/{computer}/reset`.
    #[must_use]
    pub fn on_reset_post<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(WorkerCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_reset_post = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `GET /v1/workers/{computer}/reset`.
    #[must_use]
    pub fn on_reset_get<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(WorkerCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_reset_get = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `POST /v1/workers/{computer}/archive`.
    #[must_use]
    pub fn on_archive_post<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(TransferPostCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_archive_post = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `GET /v1/workers/{computer}/archive`.
    #[must_use]
    pub fn on_archive_get<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(WorkerCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_archive_get = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `DELETE /v1/workers/{computer}/archive`.
    ///
    /// The default answer is `405 Method Not Allowed`, the reply of a
    /// Supervisor that predates archive cancellation.
    #[must_use]
    pub fn on_archive_delete<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(WorkerCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_archive_delete = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `POST /v1/workers/{computer}/restore`.
    #[must_use]
    pub fn on_restore_post<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(TransferPostCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_restore_post = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Overrides `GET /v1/workers/{computer}/restore`.
    #[must_use]
    pub fn on_restore_get<F, Fut>(mut self, handler: F) -> Self
    where
        F: Fn(WorkerCall) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.handlers.on_restore_get = Some(Arc::new(move |call| Box::pin(handler(call))));
        self
    }

    /// Binds an ephemeral loopback listener and starts the fake Supervisor.
    pub async fn start(self) -> FakeSupervisor {
        let state = SupervisorState {
            calls: Arc::new(Mutex::new(Vec::new())),
            changed: Arc::new(Notify::new()),
            reset_generation: Arc::new(AtomicU64::new(0)),
            handlers: self.handlers,
        };
        let app = Router::new()
            .route("/v1/workers", post(handle_create))
            .route(
                "/v1/workers/{computer}/reset",
                post(handle_reset_post).get(handle_reset_get),
            )
            .route(
                "/v1/workers/{computer}/archive",
                post(handle_archive_post)
                    .get(handle_archive_get)
                    .delete(handle_archive_delete),
            )
            .route(
                "/v1/workers/{computer}/restore",
                post(handle_restore_post).get(handle_restore_get),
            )
            .route("/v1/workers/{computer}/{action}", post(handle_action))
            .route("/v1/workers/{computer}", delete(handle_delete_worker))
            .route(
                "/v1/spaces/{space_id}/workers",
                delete(handle_delete_space_workers),
            )
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        FakeSupervisor {
            url: format!("http://{address}"),
            state,
            task: Some(task),
        }
    }
}

async fn handle_create(
    State(state): State<SupervisorState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    state.record(
        "POST",
        "/v1/workers".to_owned(),
        &headers,
        String::new(),
        Some(body.clone()),
    );
    if let Some(handler) = &state.handlers.on_create {
        return handler(CreateCall { headers, body }).await;
    }
    Json(json!({"container": "fake-worker"})).into_response()
}

async fn handle_action(
    State(state): State<SupervisorState>,
    Path((computer, action)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "POST",
        format!("/v1/workers/{computer}/{action}"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_action {
        return handler(ActionCall {
            computer,
            action,
            headers,
            query,
        })
        .await;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_delete_worker(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "DELETE",
        format!("/v1/workers/{computer}"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_delete_worker {
        return handler(WorkerCall {
            computer,
            headers,
            query,
        })
        .await;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_delete_space_workers(
    State(state): State<SupervisorState>,
    Path(space_id): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "DELETE",
        format!("/v1/spaces/{space_id}/workers"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_delete_space_workers {
        return handler(SpaceCall {
            space_id,
            headers,
            query,
        })
        .await;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_reset_post(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "POST",
        format!("/v1/workers/{computer}/reset"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_reset_post {
        return handler(WorkerCall {
            computer,
            headers,
            query,
        })
        .await;
    }
    let generation = state.reset_generation.fetch_add(1, Ordering::SeqCst) + 1;
    (
        StatusCode::ACCEPTED,
        Json(json!({"generation": generation})),
    )
        .into_response()
}

async fn handle_reset_get(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "GET",
        format!("/v1/workers/{computer}/reset"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_reset_get {
        return handler(WorkerCall {
            computer,
            headers,
            query,
        })
        .await;
    }
    let generation = state.reset_generation.load(Ordering::SeqCst);
    let reset_state = if generation == 0 { "none" } else { "complete" };
    Json(json!({"state": reset_state, "generation": generation})).into_response()
}

async fn handle_archive_post(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "POST",
        format!("/v1/workers/{computer}/archive"),
        &headers,
        query.clone(),
        Some(body.clone()),
    );
    if let Some(handler) = &state.handlers.on_archive_post {
        return handler(TransferPostCall {
            computer,
            headers,
            query,
            body,
        })
        .await;
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn handle_archive_get(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "GET",
        format!("/v1/workers/{computer}/archive"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_archive_get {
        return handler(WorkerCall {
            computer,
            headers,
            query,
        })
        .await;
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn handle_archive_delete(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "DELETE",
        format!("/v1/workers/{computer}/archive"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_archive_delete {
        return handler(WorkerCall {
            computer,
            headers,
            query,
        })
        .await;
    }
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

async fn handle_restore_post(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "POST",
        format!("/v1/workers/{computer}/restore"),
        &headers,
        query.clone(),
        Some(body.clone()),
    );
    if let Some(handler) = &state.handlers.on_restore_post {
        return handler(TransferPostCall {
            computer,
            headers,
            query,
            body,
        })
        .await;
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn handle_restore_get(
    State(state): State<SupervisorState>,
    Path(computer): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let query = uri.query().unwrap_or_default().to_owned();
    state.record(
        "GET",
        format!("/v1/workers/{computer}/restore"),
        &headers,
        query.clone(),
        None,
    );
    if let Some(handler) = &state.handlers.on_restore_get {
        return handler(WorkerCall {
            computer,
            headers,
            query,
        })
        .await;
    }
    StatusCode::NOT_FOUND.into_response()
}

/// A running fake Supervisor server whose task aborts on drop.
pub struct FakeSupervisor {
    url: String,
    state: SupervisorState,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl FakeSupervisor {
    /// Starts a builder for overriding individual Supervisor endpoints.
    #[must_use]
    pub fn builder() -> FakeSupervisorBuilder {
        FakeSupervisorBuilder::default()
    }

    /// Starts a default fake Supervisor answering create/start/stop/delete/reset.
    pub async fn start() -> Self {
        Self::builder().start().await
    }

    /// Returns the Supervisor's loopback base URL.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Builds a test [`WorkerConfig`] targeting this fake Supervisor.
    #[must_use]
    pub fn config(&self, token: &str, idle_timeout: Duration) -> WorkerConfig {
        WorkerConfig::for_test(&self.url, token, false, idle_timeout)
    }

    /// Returns a snapshot of every recorded HTTP call.
    #[must_use]
    pub fn calls(&self) -> Vec<RecordedCall> {
        self.state.calls.lock().unwrap().clone()
    }

    /// Returns a shared handle to the recorded calls log.
    #[must_use]
    pub fn calls_arc(&self) -> Arc<Mutex<Vec<RecordedCall>>> {
        Arc::clone(&self.state.calls)
    }

    /// Returns `(computer_id, token)` pairs recorded from `POST /v1/workers`.
    #[must_use]
    pub fn worker_tokens(&self) -> Vec<(Id, String)> {
        self.state
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.method == "POST" && call.path == "/v1/workers")
            .filter_map(|call| {
                let body = call.body.as_ref()?;
                let computer = serde_json::from_value(body.get("computer")?.clone()).ok()?;
                let token = body.get("token")?.as_str()?.to_owned();
                Some((computer, token))
            })
            .collect()
    }

    /// Waits until at least `count` requests have been recorded (or `timeout` elapses).
    ///
    /// Notifies on request receipt (once [`Self::calls`] includes the request,
    /// before any custom `on_*` handler executes).
    pub async fn wait_for_calls(&self, count: usize, timeout: Duration) {
        self.wait_until(timeout, |calls| calls.len() >= count).await;
    }

    /// Waits until `predicate` holds over [`Self::calls`] (or `timeout` elapses).
    ///
    /// Notifies on request receipt (before any custom `on_*` handler executes).
    pub async fn wait_until(&self, timeout: Duration, predicate: impl Fn(&[RecordedCall]) -> bool) {
        tokio::time::timeout(timeout, async {
            loop {
                let notified = self.state.changed.notified();
                if predicate(&self.state.calls.lock().unwrap()) {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("the fake Supervisor receives the expected calls");
    }

    /// Transfers ownership of the background task out of this RAII handle.
    #[must_use]
    pub fn into_task(mut self) -> tokio::task::JoinHandle<()> {
        self.task.take().expect("supervisor task already taken")
    }
}

impl Drop for FakeSupervisor {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use neha::id::Id;

    use super::FakeSupervisor;
    use crate::{CreateOutcome, ResetPoll, ResetPostOutcome, ResetTracking, SupervisorClient};

    #[tokio::test]
    async fn records_worker_lifecycle_reset_and_space_delete_calls() {
        let supervisor = FakeSupervisor::start().await;
        let config = supervisor
            .config("secret", Duration::from_secs(1))
            .with_space("space-1");
        let client = SupervisorClient::new(&config).unwrap();
        let computer = Id::new();
        let space = Id::new();

        assert_eq!(
            client
                .create(computer, "ws/1", "worker-token", 7)
                .await
                .unwrap(),
            CreateOutcome::Created
        );
        client.start(computer, 7).await.unwrap();
        client.stop(computer, 7).await.unwrap();
        assert!(matches!(
            client.post_reset(computer, 7).await,
            ResetPostOutcome::Accepted(1)
        ));
        let mut tracking = ResetTracking::new(0);
        assert!(matches!(
            client.poll_reset(computer, &mut tracking).await,
            ResetPoll::Complete
        ));
        client.delete_space_workers(space, true, 9).await.unwrap();

        assert_eq!(
            supervisor.worker_tokens(),
            vec![(computer, "worker-token".to_owned())]
        );
        let calls = supervisor.calls();
        assert_eq!(calls.len(), 6);
        assert_eq!(calls[0].epoch, "7");
        assert_eq!(calls[0].authorization, "Bearer secret");
        assert_eq!(calls[5].path, format!("/v1/spaces/{space}/workers"));
        assert_eq!(calls[5].epoch, "9");
        assert_eq!(calls[5].query, "keep_data=true");
    }
}
