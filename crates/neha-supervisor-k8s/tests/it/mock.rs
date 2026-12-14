//! A deterministic in-memory Kubernetes API server injected through `tower`.

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::BodyExt as _;
use kube::Client;
use serde_json::{Value, json};
use tower::service_fn;

#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
}

#[derive(Clone, Copy, Debug)]
enum ConflictMode {
    Retry,
    AdvanceEpoch(u64),
}

struct Barrier {
    resource: String,
    name: Option<String>,
    reached: Arc<Notify>,
    release: Arc<Notify>,
}

struct WatchSubscription {
    resource: &'static str,
    selector: BTreeMap<String, String>,
    tx: tokio::sync::mpsc::UnboundedSender<Bytes>,
}

#[derive(Default)]
struct State {
    objects: BTreeMap<String, Value>,
    requests: Vec<RecordedRequest>,
    patches: Vec<Value>,
    conflicts: VecDeque<(String, ConflictMode)>,
    create_failures: VecDeque<String>,
    patch_failures: VecDeque<String>,
    deferred_deletes: Vec<Barrier>,
    delayed_posts: Vec<Barrier>,
    patch_barriers: Vec<Barrier>,
    update_barriers: Vec<Barrier>,
    after_update_barriers: Vec<Barrier>,
    denied_update_holders: Vec<String>,
    update_conflicts: VecDeque<String>,
    intent_patch_barriers: Vec<(Barrier, String)>,
    intent_clear_barriers: Vec<(Barrier, String)>,
    next_resource_version: u64,
    next_generated_name: u64,
    next_uid: u64,
    barriers: Vec<Barrier>,
    watchers: Vec<WatchSubscription>,
    watch_events_enabled: bool,
    watch_rejections: BTreeMap<String, u16>,
}

/// The mock API server and its inspectable object store.
#[derive(Clone)]
pub struct MockK8s {
    state: Arc<Mutex<State>>,
}

impl MockK8s {
    /// Creates an empty API server.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                next_resource_version: 1,
                watch_events_enabled: true,
                ..State::default()
            })),
        }
    }

    /// Builds a kube-rs client whose transport is this in-memory server.
    #[must_use]
    pub fn client(&self) -> Client {
        let state = Arc::clone(&self.state);
        let service = service_fn(move |request: Request<kube::client::Body>| {
            let state = Arc::clone(&state);
            async move { Ok::<_, Infallible>(handle(state, request).await) }
        });
        Client::new(service, "neha-workers")
    }

    /// Inserts one object and assigns a fresh `uid` and `resourceVersion`.
    pub fn seed(&self, resource: &str, mut object: Value) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        let metadata = object["metadata"]
            .as_object_mut()
            .expect("seeded objects have metadata");
        let name = metadata
            .get("name")
            .and_then(Value::as_str)
            .expect("seeded objects have a name")
            .to_owned();
        metadata.insert("namespace".to_owned(), json!(resource_namespace(resource)));
        state.next_uid += 1;
        metadata.insert("uid".to_owned(), json!(format!("uid-{}", state.next_uid)));
        let version = state.next_resource_version;
        state.next_resource_version += 1;
        metadata.insert("resourceVersion".to_owned(), json!(version.to_string()));
        set_type_meta(resource, &mut object);
        state.objects.insert(key(resource, &name), object.clone());
        broadcast(&mut state, resource, "ADDED", &object);
    }

    /// Returns one stored object.
    #[must_use]
    pub fn get(&self, resource: &str, name: &str) -> Option<Value> {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .objects
            .get(&key(resource, name))
            .cloned()
    }

    /// Returns every object of one resource kind.
    #[must_use]
    pub fn list(&self, resource: &str) -> Vec<Value> {
        let prefix = format!("{resource}/");
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .objects
            .iter()
            .filter(|(key, _)| key.starts_with(&prefix))
            .map(|(_, object)| object.clone())
            .collect()
    }

    /// Removes one object without recording an API delete.
    pub fn remove(&self, resource: &str, name: &str) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        if let Some(object) = state.objects.remove(&key(resource, name)) {
            broadcast(&mut state, resource, "DELETED", &object);
        }
    }

    /// Forgets every request recorded so far.
    pub fn clear_requests(&self) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .requests
            .clear();
    }

    /// Stops delivering watch events while keeping the watch stream open.
    ///
    /// This simulates a lagging watch so a test can prove that freshly written
    /// labeled objects are visible through authoritative label queries.
    pub fn suppress_watch_events(&self) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .watch_events_enabled = false;
    }

    /// Returns the requests the client made, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .requests
            .clone()
    }

    /// Returns every PATCH body in request order.
    #[must_use]
    pub fn patches(&self) -> Vec<Value> {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .patches
            .clone()
    }

    /// Makes the next patch of one resource conflict after a concurrent write.
    pub fn conflict_next_patch(&self, resource: &str) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .conflicts
            .push_back((resource.to_owned(), ConflictMode::Retry));
    }

    /// Makes the next patch conflict and advance the stored epoch.
    pub fn conflict_next_patch_with_epoch(&self, resource: &str, epoch: u64) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .conflicts
            .push_back((resource.to_owned(), ConflictMode::AdvanceEpoch(epoch)));
    }

    /// Makes the next create of one resource fail with a backend error.
    pub fn fail_next_create(&self, resource: &str) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .create_failures
            .push_back(resource.to_owned());
    }

    /// Makes the next patch of one resource fail with a backend error.
    pub fn fail_next_patch(&self, resource: &str) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .patch_failures
            .push_back(resource.to_owned());
    }

    /// Rejects watch requests for one resource with `status`; lists still work.
    pub fn reject_watch_requests(&self, resource: &str, status: u16) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .watch_rejections
            .insert(resource.to_owned(), status);
    }

    /// Allows watch requests for one resource again.
    pub fn accept_watch_requests(&self, resource: &str) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .watch_rejections
            .remove(resource);
    }

    /// Ends every watch of one resource with a `410 Gone` error event.
    pub fn expire_watches(&self, resource: &str) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        let event = watch_error_event(410, "Expired", "too old resource version: 1 (2)");
        let mut watchers = std::mem::take(&mut state.watchers);
        watchers.retain(|watcher| {
            if watcher.resource != resource {
                return true;
            }
            if watcher.tx.is_closed() {
                return false;
            }
            let _ = watcher.tx.send(event.clone());
            false
        });
        state.watchers = watchers;
    }

    /// Closes every watch stream of one resource without an error event.
    pub fn disconnect_watches(&self, resource: &str) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        state
            .watchers
            .retain(|watcher| watcher.resource != resource);
    }

    /// Pauses the next matching update (PUT) before the mock applies it.
    pub fn pause_before_update(&self, resource: &str, name: &str) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .update_barriers
            .push(Barrier {
                resource: resource.to_owned(),
                name: Some(name.to_owned()),
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
        (reached, release)
    }

    /// Applies the next matching update (PUT), then delays its response.
    pub fn pause_after_update(&self, resource: &str, name: &str) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .after_update_barriers
            .push(Barrier {
                resource: resource.to_owned(),
                name: Some(name.to_owned()),
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
        (reached, release)
    }

    /// Fails updates whose `spec.holderIdentity` names one holder.
    pub fn deny_updates_for_holder(&self, holder: &str) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .denied_update_holders
            .push(holder.to_owned());
    }

    /// Makes the next update of one resource conflict after bumping its version.
    pub fn conflict_next_update(&self, resource: &str) {
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .update_conflicts
            .push_back(resource.to_owned());
    }

    /// Delays one accepted POST until the test releases it.
    pub fn delay_next_post(&self, resource: &str) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .delayed_posts
            .push(Barrier {
                resource: resource.to_owned(),
                name: None,
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
        (reached, release)
    }

    /// Pauses the next matching PATCH before the mock applies it.
    pub fn pause_before_patch(&self, resource: &str, name: &str) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .patch_barriers
            .push(Barrier {
                resource: resource.to_owned(),
                name: Some(name.to_owned()),
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
        (reached, release)
    }

    /// Pauses a PATCH only when it writes the named annotation.
    pub fn pause_before_intent_patch(
        &self,
        resource: &str,
        name: &str,
        annotation: &str,
    ) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .intent_patch_barriers
            .push((
                Barrier {
                    resource: resource.to_owned(),
                    name: Some(name.to_owned()),
                    reached: Arc::clone(&reached),
                    release: Arc::clone(&release),
                },
                annotation.to_owned(),
            ));
        (reached, release)
    }

    /// Pauses a PATCH only when it clears (nulls) the named annotation.
    pub fn pause_before_intent_clear(
        &self,
        resource: &str,
        name: &str,
        annotation: &str,
    ) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .intent_clear_barriers
            .push((
                Barrier {
                    resource: resource.to_owned(),
                    name: Some(name.to_owned()),
                    reached: Arc::clone(&reached),
                    release: Arc::clone(&release),
                },
                annotation.to_owned(),
            ));
        (reached, release)
    }

    /// Defers one delete after marking the object terminating.
    pub fn defer_next_delete(&self, resource: &str, name: &str) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .deferred_deletes
            .push(Barrier {
                resource: resource.to_owned(),
                name: Some(name.to_owned()),
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
        (reached, release)
    }

    /// Replaces one object's status and advances its `resourceVersion`.
    pub fn update_status(&self, resource: &str, name: &str, status: Value) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        let version = state.next_resource_version;
        state.next_resource_version += 1;
        let updated = {
            let object = state
                .objects
                .get_mut(&key(resource, name))
                .expect("status target exists");
            object["status"] = status;
            object["metadata"]["resourceVersion"] = json!(version.to_string());
            object.clone()
        };
        broadcast(&mut state, resource, "MODIFIED", &updated);
    }

    /// Replaces one object's spec and advances its `resourceVersion`.
    pub fn update_spec(&self, resource: &str, name: &str, spec: Value) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        let version = state.next_resource_version;
        state.next_resource_version += 1;
        let updated = {
            let object = state
                .objects
                .get_mut(&key(resource, name))
                .expect("spec target exists");
            object["spec"] = spec;
            object["metadata"]["resourceVersion"] = json!(version.to_string());
            object.clone()
        };
        broadcast(&mut state, resource, "MODIFIED", &updated);
    }

    /// Updates one metadata annotation and advances `resourceVersion`.
    pub fn update_annotation(&self, resource: &str, name: &str, annotation_key: &str, value: &str) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        let version = state.next_resource_version;
        state.next_resource_version += 1;
        let updated = {
            let object = state
                .objects
                .get_mut(&key(resource, name))
                .expect("annotation target exists");
            object["metadata"]["annotations"][annotation_key] = json!(value);
            object["metadata"]["resourceVersion"] = json!(version.to_string());
            object.clone()
        };
        broadcast(&mut state, resource, "MODIFIED", &updated);
    }

    /// Replaces one object's labels and advances `resourceVersion`.
    pub fn update_labels(&self, resource: &str, name: &str, labels: Value) {
        let mut state = self.state.lock().expect("mock Kubernetes state");
        let version = state.next_resource_version;
        state.next_resource_version += 1;
        let updated = {
            let object = state
                .objects
                .get_mut(&key(resource, name))
                .expect("label target exists");
            object["metadata"]["labels"] = labels;
            object["metadata"]["resourceVersion"] = json!(version.to_string());
            object.clone()
        };
        broadcast(&mut state, resource, "MODIFIED", &updated);
    }

    /// Pauses the next matching GET after it has captured the object.
    pub fn pause_after_get(&self, resource: &str, name: &str) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .barriers
            .push(Barrier {
                resource: resource.to_owned(),
                name: Some(name.to_owned()),
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
        (reached, release)
    }

    /// Pauses the next matching list after it has captured the items.
    pub fn pause_after_list(&self, resource: &str) -> (Arc<Notify>, Arc<Notify>) {
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        self.state
            .lock()
            .expect("mock Kubernetes state")
            .barriers
            .push(Barrier {
                resource: resource.to_owned(),
                name: None,
                reached: Arc::clone(&reached),
                release: Arc::clone(&release),
            });
        (reached, release)
    }
}

impl Default for MockK8s {
    fn default() -> Self {
        Self::new()
    }
}

async fn handle(state: Arc<Mutex<State>>, request: Request<kube::client::Body>) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let bytes = body.collect().await.expect("request body").to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("JSON request body")
    };
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().map(str::to_owned);
    state
        .lock()
        .expect("mock Kubernetes state")
        .requests
        .push(RecordedRequest {
            method: parts.method.to_string(),
            path: path.clone(),
            query: query.clone(),
        });
    let Some((resource, name)) = route(&path) else {
        return status_response(StatusCode::NOT_FOUND, "NotFound", "unknown route");
    };
    match parts.method {
        Method::GET => {
            if let Some(name) = name {
                read_object(&state, resource, name).await
            } else if is_watch(query.as_deref()) {
                let rejection = state
                    .lock()
                    .expect("mock Kubernetes state")
                    .watch_rejections
                    .get(resource)
                    .copied();
                if let Some(code) = rejection {
                    let status =
                        StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                    let reason = if status == StatusCode::FORBIDDEN {
                        "Forbidden"
                    } else {
                        "InternalError"
                    };
                    return status_response(status, reason, "injected watch failure");
                }
                watch_objects(&state, resource, query.as_deref())
            } else {
                list_objects(&state, resource, query.as_deref()).await
            }
        }
        Method::POST => create_object(Arc::clone(&state), resource, body).await,
        Method::PATCH => {
            patch_object(
                &state,
                resource,
                name.expect("patch names an object"),
                body,
                parts.headers.get(header::CONTENT_TYPE),
            )
            .await
        }
        Method::PUT => {
            let name = name.expect("update names an object");
            replace_object(Arc::clone(&state), resource, name, body).await
        }
        Method::DELETE => {
            delete_object(
                &state,
                resource,
                name.expect("delete names an object"),
                body,
            )
            .await
        }
        _ => status_response(StatusCode::METHOD_NOT_ALLOWED, "MethodNotAllowed", "method"),
    }
}

fn is_watch(query: Option<&str>) -> bool {
    query.is_some_and(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .any(|(key, value)| key == "watch" && (value == "true" || value == "1"))
    })
}

fn watch_objects(
    state: &Arc<Mutex<State>>,
    resource: &'static str,
    query: Option<&str>,
) -> Response<Body> {
    let selector = label_selector(query.unwrap_or_default());
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
    state
        .lock()
        .expect("mock Kubernetes state")
        .watchers
        .push(WatchSubscription {
            resource,
            selector,
            tx,
        });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|bytes| (Ok::<Bytes, std::io::Error>(bytes), rx))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from_stream(stream))
        .expect("watch response builder")
}

fn watch_error_event(code: u16, reason: &str, message: &str) -> Bytes {
    let event = json!({
        "type": "ERROR",
        "object": {
            "apiVersion": "v1",
            "kind": "Status",
            "metadata": {},
            "status": "Failure",
            "message": message,
            "reason": reason,
            "code": code,
        }
    });
    Bytes::from(format!("{event}\n"))
}

fn broadcast(state: &mut State, resource: &str, event: &str, object: &Value) {
    if !state.watch_events_enabled {
        return;
    }
    let labels = object["metadata"]["labels"].as_object();
    let watchers = std::mem::take(&mut state.watchers);
    state.watchers = watchers
        .into_iter()
        .filter(|watcher| {
            if watcher.tx.is_closed() {
                return false;
            }
            if watcher.resource != resource {
                return true;
            }
            let matches = watcher.selector.iter().all(|(key, value)| {
                labels
                    .and_then(|labels| labels.get(key))
                    .and_then(Value::as_str)
                    == Some(value.as_str())
            });
            if !matches {
                return true;
            }
            let line = format!("{}\n", json!({ "type": event, "object": object }));
            watcher.tx.send(Bytes::from(line)).is_ok()
        })
        .collect();
}

fn route(path: &str) -> Option<(&'static str, Option<&str>)> {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let (index, resource) = segments.iter().enumerate().find_map(|(index, segment)| {
        let resource = match *segment {
            "configmaps" => "configmaps",
            "leases" => "leases",
            "persistentvolumeclaims" => "persistentvolumeclaims",
            "secrets" => "secrets",
            "pods" => "pods",
            "jobs" => "jobs",
            _ => return None,
        };
        Some((index, resource))
    })?;
    Some((resource, segments.get(index + 1).copied()))
}

async fn read_object(state: &Mutex<State>, resource: &str, name: &str) -> Response<Body> {
    let response = {
        let state = state.lock().expect("mock Kubernetes state");
        match state.objects.get(&key(resource, name)) {
            Some(object) => json_response(StatusCode::OK, object.clone()),
            None => status_response(StatusCode::NOT_FOUND, "NotFound", "object not found"),
        }
    };
    wait_for_barrier(state, resource, Some(name)).await;
    response
}

async fn list_objects(state: &Mutex<State>, resource: &str, query: Option<&str>) -> Response<Body> {
    let response = {
        let state = state.lock().expect("mock Kubernetes state");
        let selector = label_selector(query.unwrap_or_default());
        let prefix = format!("{resource}/");
        let items: Vec<Value> = state
            .objects
            .iter()
            .filter(|(key, object)| {
                key.starts_with(&prefix)
                    && selector.iter().all(|(key, value)| {
                        object["metadata"]["labels"][key] == Value::String(value.clone())
                    })
            })
            .map(|(_, object)| object.clone())
            .collect();
        let (api_version, kind) = list_type(resource);
        json_response(
            StatusCode::OK,
            json!({
                "apiVersion": api_version,
                "kind": kind,
                "metadata": { "resourceVersion": state.next_resource_version.to_string() },
                "items": items,
            }),
        )
    };
    wait_for_barrier(state, resource, None).await;
    response
}

async fn wait_for_barrier(state: &Mutex<State>, resource: &str, name: Option<&str>) {
    let barrier = {
        let mut state = state.lock().expect("mock Kubernetes state");
        let position = state
            .barriers
            .iter()
            .position(|barrier| barrier.resource == resource && barrier.name.as_deref() == name);
        position.map(|position| state.barriers.remove(position))
    };
    if let Some(barrier) = barrier {
        barrier.reached.notify_one();
        barrier.release.notified().await;
    }
}

async fn create_object(
    state: Arc<Mutex<State>>,
    resource: &str,
    mut object: Value,
) -> Response<Body> {
    let (name, delayed) = {
        let mut state = state.lock().expect("mock Kubernetes state");
        if state
            .create_failures
            .front()
            .is_some_and(|target| target == resource)
        {
            state.create_failures.pop_front();
            return status_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalError",
                "injected create failure",
            );
        }
        let name = match object["metadata"]["name"].as_str() {
            Some(name) => name.to_owned(),
            None => {
                let generate_name = object["metadata"]["generateName"]
                    .as_str()
                    .expect("created objects have a name or generateName");
                let generated = format!("{generate_name}{}", state.next_generated_name);
                state.next_generated_name += 1;
                object["metadata"]["name"] = json!(generated.clone());
                generated
            }
        };
        if state.objects.contains_key(&key(resource, &name)) {
            return status_response(
                StatusCode::CONFLICT,
                "AlreadyExists",
                "object already exists",
            );
        }
        let position = state
            .delayed_posts
            .iter()
            .position(|barrier| barrier.resource == resource);
        let delayed = position.map(|position| state.delayed_posts.remove(position));
        (name, delayed)
    };
    if let Some(barrier) = delayed {
        let commit_state = Arc::clone(&state);
        let commit_resource = resource.to_owned();
        let commit_name = name.clone();
        let commit_object = object.clone();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            barrier.release.notified().await;
            let response =
                commit_created_object(&commit_state, &commit_resource, &commit_name, commit_object);
            let _ = done_tx.send(response);
        });
        barrier.reached.notify_one();
        return done_rx.await.unwrap_or_else(|_| {
            status_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalError",
                "the committed response was lost",
            )
        });
    }
    commit_created_object(&state, resource, &name, object)
}

fn commit_created_object(
    state: &Mutex<State>,
    resource: &str,
    name: &str,
    mut object: Value,
) -> Response<Body> {
    let mut state = state.lock().expect("mock Kubernetes state");
    if state.objects.contains_key(&key(resource, name)) {
        return status_response(
            StatusCode::CONFLICT,
            "AlreadyExists",
            "object already exists",
        );
    }
    set_type_meta(resource, &mut object);
    state.next_uid += 1;
    object["metadata"]["uid"] = json!(format!("uid-{}", state.next_uid));
    let version = state.next_resource_version;
    state.next_resource_version += 1;
    object["metadata"]["resourceVersion"] = json!(version.to_string());
    object["metadata"]["namespace"] = json!(resource_namespace(resource));
    state.objects.insert(key(resource, name), object.clone());
    broadcast(&mut state, resource, "ADDED", &object);
    json_response(StatusCode::CREATED, object)
}

async fn patch_object(
    state: &Mutex<State>,
    resource: &str,
    name: &str,
    patch: Value,
    content_type: Option<&HeaderValue>,
) -> Response<Body> {
    {
        let mut state = state.lock().expect("mock Kubernetes state");
        state.patches.push(patch.clone());
        if state
            .patch_failures
            .front()
            .is_some_and(|target| target == resource)
        {
            state.patch_failures.pop_front();
            return status_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalError",
                "injected patch failure",
            );
        }
    }
    wait_for_patch_barrier(state, resource, name, &patch).await;
    let mut state = state.lock().expect("mock Kubernetes state");
    let object_key = key(resource, name);
    let Some(current) = state.objects.get(&object_key).cloned() else {
        if patch["metadata"]["resourceVersion"].is_string() {
            return status_response(StatusCode::CONFLICT, "Conflict", "object changed");
        }
        let mut object = patch;
        set_type_meta(resource, &mut object);
        state.next_uid += 1;
        object["metadata"]["uid"] = json!(format!("uid-{}", state.next_uid));
        let version = state.next_resource_version;
        state.next_resource_version += 1;
        object["metadata"]["resourceVersion"] = json!(version.to_string());
        object["metadata"]["namespace"] = json!(resource_namespace(resource));
        state.objects.insert(object_key, object.clone());
        broadcast(&mut state, resource, "ADDED", &object);
        return json_response(StatusCode::CREATED, object);
    };
    if let Some(expected) = patch["metadata"]["resourceVersion"].as_str()
        && current["metadata"]["resourceVersion"].as_str() != Some(expected)
    {
        return status_response(StatusCode::CONFLICT, "Conflict", "resourceVersion changed");
    }
    if state
        .conflicts
        .front()
        .is_some_and(|(target, _)| target == resource)
    {
        let (_, mode) = state
            .conflicts
            .pop_front()
            .expect("the front conflict exists");
        let version = state.next_resource_version;
        state.next_resource_version += 1;
        let current = state
            .objects
            .get_mut(&object_key)
            .expect("the object still exists");
        current["metadata"]["resourceVersion"] = json!(version.to_string());
        if let ConflictMode::AdvanceEpoch(epoch) = mode {
            match resource {
                "configmaps" => {
                    current["data"]["neha.epoch"] = json!(epoch.to_string());
                }
                "persistentvolumeclaims" => {
                    current["metadata"]["annotations"]["neha.epoch"] = json!(epoch.to_string());
                }
                _ => {}
            }
        }
        return status_response(StatusCode::CONFLICT, "Conflict", "concurrent write");
    }
    let apply = content_type.is_some_and(|value| {
        value
            .to_str()
            .is_ok_and(|value| value.starts_with("application/apply-patch"))
    });
    let mut updated = if apply {
        merge_json(current, &patch, true)
    } else {
        merge_json(current, &patch, false)
    };
    set_type_meta(resource, &mut updated);
    bump_resource_version(&mut updated, &mut state.next_resource_version);
    state.objects.insert(object_key, updated.clone());
    broadcast(&mut state, resource, "MODIFIED", &updated);
    json_response(StatusCode::OK, updated)
}

async fn wait_for_patch_barrier(state: &Mutex<State>, resource: &str, name: &str, patch: &Value) {
    let intent_barrier = {
        let mut state = state.lock().expect("mock Kubernetes state");
        let position = state
            .intent_patch_barriers
            .iter()
            .position(|(barrier, annotation)| {
                barrier.resource == resource
                    && barrier.name.as_deref() == Some(name)
                    && patch["metadata"]["annotations"].get(annotation).is_some()
            });
        position.map(|position| state.intent_patch_barriers.remove(position).0)
    };
    if let Some(barrier) = intent_barrier {
        barrier.reached.notify_one();
        barrier.release.notified().await;
        return;
    }
    let clear_barrier = {
        let mut state = state.lock().expect("mock Kubernetes state");
        let position = state
            .intent_clear_barriers
            .iter()
            .position(|(barrier, annotation)| {
                barrier.resource == resource
                    && barrier.name.as_deref() == Some(name)
                    && patch["metadata"]["annotations"]
                        .get(annotation)
                        .is_some_and(Value::is_null)
            });
        position.map(|position| state.intent_clear_barriers.remove(position).0)
    };
    if let Some(barrier) = clear_barrier {
        barrier.reached.notify_one();
        barrier.release.notified().await;
        return;
    }
    let barrier = {
        let mut state = state.lock().expect("mock Kubernetes state");
        let position = state.patch_barriers.iter().position(|barrier| {
            barrier.resource == resource && barrier.name.as_deref() == Some(name)
        });
        position.map(|position| state.patch_barriers.remove(position))
    };
    if let Some(barrier) = barrier {
        barrier.reached.notify_one();
        barrier.release.notified().await;
    }
}

async fn wait_for_update_barrier(state: &Mutex<State>, resource: &str, name: &str) {
    let barrier = {
        let mut state = state.lock().expect("mock Kubernetes state");
        let position = state.update_barriers.iter().position(|barrier| {
            barrier.resource == resource && barrier.name.as_deref() == Some(name)
        });
        position.map(|position| state.update_barriers.remove(position))
    };
    if let Some(barrier) = barrier {
        barrier.reached.notify_one();
        barrier.release.notified().await;
    }
}

async fn replace_object(
    state: Arc<Mutex<State>>,
    resource: &str,
    name: &str,
    mut object: Value,
) -> Response<Body> {
    wait_for_update_barrier(&state, resource, name).await;
    let (response, after_update) = {
        let mut state = state.lock().expect("mock Kubernetes state");
        if let Some(holder) = object["spec"]["holderIdentity"].as_str()
            && state
                .denied_update_holders
                .iter()
                .any(|denied| denied == holder)
        {
            return status_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "InternalError",
                "injected holder update failure",
            );
        }
        if state
            .update_conflicts
            .front()
            .is_some_and(|target| target == resource)
        {
            state.update_conflicts.pop_front();
            let version = state.next_resource_version;
            state.next_resource_version += 1;
            if let Some(current) = state.objects.get_mut(&key(resource, name)) {
                current["metadata"]["resourceVersion"] = json!(version.to_string());
            }
            return status_response(StatusCode::CONFLICT, "Conflict", "injected update conflict");
        }
        let object_key = key(resource, name);
        let Some(current) = state.objects.get(&object_key).cloned() else {
            return status_response(StatusCode::NOT_FOUND, "NotFound", "object not found");
        };
        let expected = object["metadata"]["resourceVersion"].as_str();
        if expected.is_none() || expected != current["metadata"]["resourceVersion"].as_str() {
            return status_response(StatusCode::CONFLICT, "Conflict", "resourceVersion changed");
        }
        if object["metadata"]["uid"].is_null() {
            object["metadata"]["uid"] = current["metadata"]["uid"].clone();
        }
        object["metadata"]["namespace"] = json!(resource_namespace(resource));
        set_type_meta(resource, &mut object);
        bump_resource_version(&mut object, &mut state.next_resource_version);
        state.objects.insert(object_key, object.clone());
        broadcast(&mut state, resource, "MODIFIED", &object);
        let after_update = {
            let position = state.after_update_barriers.iter().position(|barrier| {
                barrier.resource == resource && barrier.name.as_deref() == Some(name)
            });
            position.map(|position| state.after_update_barriers.remove(position))
        };
        (json_response(StatusCode::OK, object), after_update)
    };
    if let Some(barrier) = after_update {
        barrier.reached.notify_one();
        barrier.release.notified().await;
    }
    response
}

async fn delete_object(
    state: &Mutex<State>,
    resource: &str,
    name: &str,
    options: Value,
) -> Response<Body> {
    let (response, deferred) = {
        let mut state = state.lock().expect("mock Kubernetes state");
        let object_key = key(resource, name);
        let Some(current) = state.objects.get(&object_key).cloned() else {
            return status_response(StatusCode::NOT_FOUND, "NotFound", "object not found");
        };
        if let Some(expected) = options["preconditions"]["resourceVersion"].as_str()
            && current["metadata"]["resourceVersion"].as_str() != Some(expected)
        {
            return status_response(StatusCode::CONFLICT, "Conflict", "resourceVersion changed");
        }
        if let Some(expected) = options["preconditions"]["uid"].as_str()
            && current["metadata"]["uid"].as_str() != Some(expected)
        {
            return status_response(StatusCode::CONFLICT, "Conflict", "uid changed");
        }
        let position = state.deferred_deletes.iter().position(|barrier| {
            barrier.resource == resource && barrier.name.as_deref() == Some(name)
        });
        let deferred = position.map(|position| state.deferred_deletes.remove(position));
        let response = json_response(
            StatusCode::OK,
            json!({
                "apiVersion": "v1",
                "kind": "Status",
                "metadata": {},
                "status": "Success",
                "code": 200,
            }),
        );
        if let Some(barrier) = deferred {
            let updated = {
                let object = state.objects.get_mut(&object_key).expect("object exists");
                object["metadata"]["deletionTimestamp"] = json!("2026-12-05T00:00:00Z");
                object.clone()
            };
            broadcast(&mut state, resource, "MODIFIED", &updated);
            (response, Some(barrier))
        } else {
            let removed = state.objects.remove(&object_key).expect("object exists");
            broadcast(&mut state, resource, "DELETED", &removed);
            (response, None)
        }
    };
    if let Some(barrier) = deferred {
        barrier.reached.notify_one();
        barrier.release.notified().await;
    }
    response
}

fn merge_json(current: Value, patch: &Value, apply: bool) -> Value {
    match (current, patch) {
        (Value::Object(mut current), Value::Object(patch)) => {
            for (key, value) in patch {
                if value.is_null() && !apply {
                    current.remove(key);
                } else {
                    let previous = current.remove(key).unwrap_or(Value::Null);
                    current.insert(key.clone(), merge_json(previous, value, apply));
                }
            }
            Value::Object(current)
        }
        (_, patch) => patch.clone(),
    }
}

fn bump_resource_version(object: &mut Value, next: &mut u64) {
    let version = *next;
    *next += 1;
    object["metadata"]["resourceVersion"] = json!(version.to_string());
}

fn set_type_meta(resource: &str, object: &mut Value) {
    let (api_version, kind) = match resource {
        "configmaps" => ("v1", "ConfigMap"),
        "persistentvolumeclaims" => ("v1", "PersistentVolumeClaim"),
        "secrets" => ("v1", "Secret"),
        "pods" => ("v1", "Pod"),
        "jobs" => ("batch/v1", "Job"),
        "leases" => ("coordination.k8s.io/v1", "Lease"),
        _ => panic!("unknown mock resource {resource}"),
    };
    object["apiVersion"] = json!(api_version);
    object["kind"] = json!(kind);
}

fn list_type(resource: &str) -> (&'static str, &'static str) {
    match resource {
        "configmaps" => ("v1", "ConfigMapList"),
        "persistentvolumeclaims" => ("v1", "PersistentVolumeClaimList"),
        "secrets" => ("v1", "SecretList"),
        "pods" => ("v1", "PodList"),
        "jobs" => ("batch/v1", "JobList"),
        "leases" => ("coordination.k8s.io/v1", "LeaseList"),
        _ => panic!("unknown mock resource {resource}"),
    }
}

fn resource_namespace(resource: &str) -> &'static str {
    if resource == "leases" {
        "neha-system"
    } else {
        "neha-workers"
    }
}

fn label_selector(query: &str) -> BTreeMap<String, String> {
    let mut selector = BTreeMap::new();
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == "labelSelector" {
            for requirement in value.split(',') {
                let Some((key, value)) = requirement.split_once('=') else {
                    continue;
                };
                selector.insert(key.to_owned(), value.to_owned());
            }
        }
    }
    selector
}

fn key(resource: &str, name: &str) -> String {
    format!("{resource}/{name}")
}

fn json_response(status: StatusCode, body: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&body).expect("JSON response"),
        ))
        .expect("response builder")
}

fn status_response(status: StatusCode, reason: &str, message: &str) -> Response<Body> {
    json_response(
        status,
        json!({
            "apiVersion": "v1",
            "kind": "Status",
            "metadata": {},
            "status": "Failure",
            "reason": reason,
            "message": message,
            "code": status.as_u16(),
        }),
    )
}
