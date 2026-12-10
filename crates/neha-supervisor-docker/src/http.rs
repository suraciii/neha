//! The Supervisor's HTTP contract.
//!
//! `/healthz` is public. Every other route requires the shared Bearer token,
//! compared in constant time. The body and status shapes match the container
//! Supervisor so the Space's existing client needs no branch, with one
//! addition: `POST /v1/workers` answers `503` with `Retry-After: 1` until the
//! desktop launcher registers the local Space's origin.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use neha::cluster::valid_identifier;
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;

use crate::config::RuntimeMode;
use crate::error::Error;
use crate::supervisor::Supervisor;
use crate::worker::CreateWorker;

/// State shared by the Supervisor's handlers.
pub struct AppState {
    supervisor: Arc<Supervisor>,
    token: String,
}

impl AppState {
    /// Builds HTTP state around a Supervisor and its shared token.
    #[must_use]
    pub fn new(supervisor: Arc<Supervisor>, token: impl Into<String>) -> Self {
        Self {
            supervisor,
            token: token.into(),
        }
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
        );
    if state.supervisor.mode() == RuntimeMode::Local {
        app = app.route("/v1/local-space", put(register_space));
    }
    app.layer(from_fn_with_state(Arc::clone(&state), authorize))
        .with_state(state)
}

async fn health() -> Response {
    Json(json!({"ok": true})).into_response()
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
    record_epoch(&state, &headers);
    let value = json_object(&body)?;
    let request: neha::cluster::CreateWorkerRequest = serde_json::from_value(value)
        .map_err(|_| Error::BadRequest("the request body is not a valid JSON object".to_owned()))?;
    let container = state
        .supervisor
        .ensure_worker(CreateWorker {
            computer: &request.computer,
            workspace: &request.workspace,
            space_id: request.space_id.as_deref(),
            public_host: request.public_host.as_deref(),
            token: &request.token,
            image: request.image.as_deref(),
        })
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"container": container}))).into_response())
}

async fn start_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    request: Request,
) -> Result<StatusCode, Error> {
    record_epoch(&state, &headers);
    let computer = computer_id(&computer)?;
    let space_id = space_id_query(request.uri().query())?;
    state
        .supervisor
        .start_worker(&computer, space_id.as_deref())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    request: Request,
) -> Result<StatusCode, Error> {
    record_epoch(&state, &headers);
    let computer = computer_id(&computer)?;
    let space_id = space_id_query(request.uri().query())?;
    state
        .supervisor
        .stop_worker(&computer, space_id.as_deref())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reset_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    request: Request,
) -> Result<Response, Error> {
    record_epoch(&state, &headers);
    let computer = computer_id(&computer)?;
    let space_id = space_id_query(request.uri().query())?;
    let generation = state
        .supervisor
        .reset_worker(&computer, space_id.as_deref())
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"generation": generation})),
    )
        .into_response())
}

async fn reset_status(
    State(state): State<Arc<AppState>>,
    Path(computer): Path<String>,
    request: Request,
) -> Result<Response, Error> {
    let computer = computer_id(&computer)?;
    let space_id = space_id_query(request.uri().query())?;
    let (reset, generation) = state
        .supervisor
        .reset_status(&computer, space_id.as_deref())?;
    Ok(Json(json!({
        "state": reset.as_str(),
        "generation": generation,
    }))
    .into_response())
}

async fn delete_worker(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(computer): Path<String>,
    request: Request,
) -> Result<StatusCode, Error> {
    record_epoch(&state, &headers);
    let computer = computer_id(&computer)?;
    let space_id = space_id_query(request.uri().query())?;
    if !state
        .supervisor
        .delete_worker(&computer, space_id.as_deref())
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
    request: Request,
) -> Result<StatusCode, Error> {
    record_epoch(&state, &headers);
    if !valid_identifier(&space_id) {
        return Err(Error::BadRequest("space is not an identifier".to_owned()));
    }
    let keep_data = keep_data_query(request.uri().query())?;
    state
        .supervisor
        .delete_space_workers(&space_id, keep_data)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn register_space(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, Error> {
    record_epoch(&state, &headers);
    let value = json_object(&body)?;
    let url = value
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("url is required".to_owned()))?;
    let host = value
        .get("host")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("host is required".to_owned()))?;
    state.supervisor.register_space(url, host)?;
    Ok(StatusCode::NO_CONTENT)
}

fn json_object(body: &Bytes) -> Result<Value, Error> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| Error::BadRequest("the request body is not JSON".to_owned()))?;
    if !value.is_object() {
        return Err(Error::BadRequest(
            "the request body is not an object".to_owned(),
        ));
    }
    Ok(value)
}

fn computer_id(value: &str) -> Result<String, Error> {
    if valid_identifier(value) {
        Ok(value.to_owned())
    } else {
        Err(Error::BadRequest(
            "computer is not an identifier".to_owned(),
        ))
    }
}

fn record_epoch(state: &AppState, headers: &HeaderMap) {
    let value = headers
        .get(neha::cluster::EPOCH_HEADER)
        .and_then(|value| value.to_str().ok());
    state.supervisor.record_epoch(value);
}

/// Reads the first `space_id` value, ignoring a blank one as the Supervisor
/// contract does, and refusing invalid percent-encoding or non-UTF-8 bytes.
fn space_id_query(query: Option<&str>) -> Result<Option<String>, Error> {
    let values = query_values(query, "space_id")?;
    let Some(value) = values.into_iter().next() else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }
    if !valid_identifier(&value) {
        return Err(Error::BadRequest("space is not an identifier".to_owned()));
    }
    Ok(Some(value))
}

/// Reads `keep_data`, which defaults to `true` and accepts one boolean value.
fn keep_data_query(query: Option<&str>) -> Result<bool, Error> {
    let values = query_values(query, "keep_data")?;
    if values.is_empty() {
        return Ok(true);
    }
    if values.len() != 1 || !matches!(values[0].as_str(), "true" | "false") {
        return Err(Error::BadRequest(
            "keep_data must be true or false".to_owned(),
        ));
    }
    Ok(values[0] == "true")
}

fn query_values(query: Option<&str>, name: &str) -> Result<Vec<String>, Error> {
    let Some(query) = query else {
        return Ok(Vec::new());
    };
    let mut values = Vec::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = form_decode(key)?;
        let value = form_decode(value)?;
        if key == name {
            values.push(value);
        }
    }
    Ok(values)
}

fn form_decode(value: &str) -> Result<String, Error> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                if index + 2 >= bytes.len() {
                    return Err(Error::BadRequest(
                        "the query string is not valid percent-encoding".to_owned(),
                    ));
                }
                let (Some(high), Some(low)) =
                    (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
                else {
                    return Err(Error::BadRequest(
                        "the query string is not valid percent-encoding".to_owned(),
                    ));
                };
                decoded.push((high << 4) | low);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded)
        .map_err(|_| Error::BadRequest("the query string is not valid UTF-8".to_owned()))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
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
    use axum::http::{Method, Request as HttpRequest};
    use futures_util::future::BoxFuture;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";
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
        let docker = Arc::new(FakeDocker {
            calls: Mutex::new(Vec::new()),
            handler,
            stream_handler,
        });
        let registration = Arc::new(std::sync::RwLock::new(None));
        let settings = Settings {
            mode: RuntimeMode::Local,
            image: "neha-worker:test".to_owned(),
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
        assert!(body_text(response).await.is_empty());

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
    async fn invalid_requests_answer_four_hundred_with_the_contract_message() {
        let (app, _, _) = app(true);
        let bodies = [
            ("not json".to_owned(), "the request body is not JSON"),
            ("[]".to_owned(), "the request body is not an object"),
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
                .body(Body::from(body.clone()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
            assert!(body_text(response).await.contains(message), "{body}");
        }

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
            .oneshot(request(Method::DELETE, &format!("/v1/workers/{COMPUTER}")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = app
            .clone()
            .oneshot(request(
                Method::DELETE,
                "/v1/spaces/01a22339-d491-72c4-96c4-aa076e308e2f/workers?keep_data=",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .oneshot(request(
                Method::DELETE,
                "/v1/spaces/01a22339-d491-72c4-96c4-aa076e308e2f/workers?keep_data=false",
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

    #[test]
    fn query_parsing_matches_the_supervisor_contract() {
        assert_eq!(space_id_query(None).unwrap(), None);
        assert_eq!(space_id_query(Some("space_id=")).unwrap(), None);
        assert_eq!(
            space_id_query(Some("space_id=01a22339-d491-72c4-96c4-aa076e308e2f"))
                .unwrap()
                .as_deref(),
            Some("01a22339-d491-72c4-96c4-aa076e308e2f")
        );
        assert!(space_id_query(Some("space_id=nope")).is_err());
        assert!(keep_data_query(None).unwrap());
        assert!(keep_data_query(Some("keep_data=true")).unwrap());
        assert!(!keep_data_query(Some("keep_data=false")).unwrap());
        assert!(keep_data_query(Some("keep_data=")).is_err());
        assert!(keep_data_query(Some("keep_data=true&keep_data=false")).is_err());
        assert!(keep_data_query(Some("keep_data=1")).is_err());
        assert_eq!(
            query_values(Some("a=1&b=two+words&c=%41"), "b").unwrap(),
            vec!["two words".to_owned()]
        );
        assert_eq!(
            query_values(Some("a=1&b=two+words&c=%41"), "c").unwrap(),
            vec!["A".to_owned()]
        );
        assert!(space_id_query(Some("space_id=%ff")).is_err());
        assert!(space_id_query(Some("space_id=%2")).is_err());
        assert!(space_id_query(Some("space_id=%zz")).is_err());
        assert!(keep_data_query(Some("keep_data=%ff")).is_err());
    }

    #[tokio::test]
    async fn unauthenticated_requests_answer_401_before_routing() {
        let (app, _, _) = app(true);
        for (method, path) in [
            (Method::GET, "/v1/unknown"),
            (Method::GET, "/v1/workers"),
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
            assert!(body_text(response).await.is_empty());
        }
    }

    #[tokio::test]
    async fn invalid_utf8_query_and_invalid_batch_delete_paths_answer_400_or_404() {
        let (app, _, docker) = app(true);
        let space = "01a22339-d491-72c4-96c4-aa076e308e2f";
        for (method, path) in [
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
            let response = app
                .clone()
                .oneshot(request(method.clone(), &path))
                .await
                .unwrap();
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
            .oneshot(request(
                Method::DELETE,
                &format!("/v1/spaces/{space}/workers"),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(space_ws.join("sentinel.txt")).unwrap(),
            "keep"
        );
    }
}
