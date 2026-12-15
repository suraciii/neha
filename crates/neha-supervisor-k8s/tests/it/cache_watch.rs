//! Reflector watch resumption, rapid EOF, and expired-watch backoff tests.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request, Response, StatusCode, header};
use kube::Client;
use neha_supervisor_k8s::{Config, Supervisor};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tower::service_fn;

const TOKEN: &str = "supervisor-secret";

#[derive(Clone)]
struct RecordedRequest {
    resource: String,
    watch: bool,
    resource_version: Option<String>,
}

struct WatchSubscription {
    resource: String,
    tx: mpsc::UnboundedSender<Bytes>,
}

#[derive(Default)]
struct ApiState {
    requests: Vec<RecordedRequest>,
    watchers: Vec<WatchSubscription>,
    resource_version: u64,
    close_watches_immediately: BTreeSet<String>,
    watch_rejections: BTreeMap<String, u16>,
}

/// A minimal in-memory Kubernetes API server for reflector tests.
struct WatchApi {
    state: Arc<Mutex<ApiState>>,
}

impl WatchApi {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ApiState {
                resource_version: 1,
                ..ApiState::default()
            })),
        }
    }

    fn client(&self) -> Client {
        let state = Arc::clone(&self.state);
        let service = service_fn(move |request: Request<kube::client::Body>| {
            let state = Arc::clone(&state);
            async move { Ok::<_, Infallible>(handle(state, request).await) }
        });
        Client::new(service, "neha-workers")
    }

    fn lists(&self, resource: &str) -> usize {
        self.state
            .lock()
            .expect("mock API state")
            .requests
            .iter()
            .filter(|request| request.resource == resource && !request.watch)
            .count()
    }

    fn watches(&self, resource: &str) -> usize {
        self.state
            .lock()
            .expect("mock API state")
            .requests
            .iter()
            .filter(|request| request.resource == resource && request.watch)
            .count()
    }

    fn watch_versions(&self, resource: &str) -> Vec<String> {
        self.state
            .lock()
            .expect("mock API state")
            .requests
            .iter()
            .filter(|request| request.resource == resource && request.watch)
            .filter_map(|request| request.resource_version.clone())
            .collect()
    }

    fn send_event(&self, resource: &str, event: Value) {
        let bytes = Bytes::from(format!(
            "{}\n",
            serde_json::to_string(&event).expect("event JSON")
        ));
        let mut state = self.state.lock().expect("mock API state");
        let watchers = std::mem::take(&mut state.watchers);
        state.watchers = watchers
            .into_iter()
            .filter(|watcher| {
                if watcher.resource != resource {
                    return true;
                }
                watcher.tx.send(bytes.clone()).is_ok()
            })
            .collect();
    }

    fn close_watches(&self, resource: &str) {
        self.state
            .lock()
            .expect("mock API state")
            .watchers
            .retain(|watcher| watcher.resource != resource);
    }

    fn expire_watches(&self, resource: &str) {
        let event = json!({
            "type": "ERROR",
            "object": {
                "apiVersion": "v1",
                "kind": "Status",
                "metadata": {},
                "status": "Failure",
                "message": "too old resource version",
                "reason": "Expired",
                "code": 410,
            },
        });
        let bytes = Bytes::from(format!("{event}\n"));
        let mut state = self.state.lock().expect("mock API state");
        let watchers = std::mem::take(&mut state.watchers);
        state.watchers = watchers
            .into_iter()
            .filter(|watcher| {
                if watcher.resource != resource {
                    return true;
                }
                let _ = watcher.tx.send(bytes.clone());
                false
            })
            .collect();
    }

    fn close_new_watches(&self, resource: &str) {
        self.state
            .lock()
            .expect("mock API state")
            .close_watches_immediately
            .insert(resource.to_owned());
    }

    fn reject_watches(&self, resource: &str, status: u16) {
        self.state
            .lock()
            .expect("mock API state")
            .watch_rejections
            .insert(resource.to_owned(), status);
    }
}

async fn handle(
    state: Arc<Mutex<ApiState>>,
    request: Request<kube::client::Body>,
) -> Response<Body> {
    let (parts, _body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().map(str::to_owned);
    let Some(resource) = path
        .ends_with("/pods")
        .then_some("pods")
        .or_else(|| path.ends_with("/jobs").then_some("jobs"))
    else {
        return status_response(StatusCode::NOT_FOUND, "NotFound", "unknown route");
    };
    let is_watch =
        query_value(query.as_deref(), "watch").is_some_and(|value| value == "true" || value == "1");
    let resource_version = query_value(query.as_deref(), "resourceVersion");
    let rejection = {
        let mut state = state.lock().expect("mock API state");
        state.requests.push(RecordedRequest {
            resource: resource.to_owned(),
            watch: is_watch,
            resource_version,
        });
        state.watch_rejections.get(resource).copied()
    };
    if parts.method != Method::GET {
        return status_response(StatusCode::METHOD_NOT_ALLOWED, "MethodNotAllowed", "method");
    }
    if !is_watch {
        let version = state.lock().expect("mock API state").resource_version;
        return json_response(StatusCode::OK, list_json(resource, version));
    }
    if let Some(code) = rejection {
        return status_response(
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            "InjectedWatchRejection",
            "injected watch failure",
        );
    }
    let (tx, rx) = mpsc::unbounded_channel::<Bytes>();
    let immediate = state
        .lock()
        .expect("mock API state")
        .close_watches_immediately
        .contains(resource);
    if !immediate {
        state
            .lock()
            .expect("mock API state")
            .watchers
            .push(WatchSubscription {
                resource: resource.to_owned(),
                tx,
            });
    }
    // When `immediate` is set the sender drops at the end of this function, so
    // the response body ends at once without delivering an event.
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

fn query_value(query: Option<&str>, name: &str) -> Option<String> {
    query.and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    })
}

fn list_json(resource: &str, resource_version: u64) -> Value {
    let (api_version, kind) = match resource {
        "pods" => ("v1", "PodList"),
        "jobs" => ("batch/v1", "JobList"),
        _ => panic!("unknown mock resource {resource}"),
    };
    json!({
        "apiVersion": api_version,
        "kind": kind,
        "metadata": { "resourceVersion": resource_version.to_string() },
        "items": [],
    })
}

fn pod_version(name: &str, resource_version: &str) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": name,
            "namespace": "neha-workers",
            "resourceVersion": resource_version,
        },
        "spec": {
            "containers": [{ "name": "holder", "image": "other:test" }],
            "restartPolicy": "Never",
            "volumes": [{
                "name": "workspace",
                "persistentVolumeClaim": { "claimName": "claim-a" },
            }],
        },
        "status": { "phase": "Running" },
    })
}

fn bookmark_event(resource: &str, resource_version: &str) -> Value {
    let kind = match resource {
        "pods" => "Pod",
        "jobs" => "Job",
        _ => panic!("unknown mock resource {resource}"),
    };
    json!({
        "type": "BOOKMARK",
        "object": {
            "apiVersion": "v1",
            "kind": kind,
            "metadata": { "resourceVersion": resource_version },
        },
    })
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

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

async fn wait_until(mut condition: impl FnMut() -> bool, what: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

#[tokio::test]
async fn a_healthy_watch_eof_resumes_from_the_last_event_or_bookmark_without_relisting() {
    let api = WatchApi::new();
    let supervisor = Arc::new(Supervisor::new(
        api.client(),
        Config::new("neha-workers", TOKEN),
    ));
    supervisor.start_cache();
    tokio::time::timeout(Duration::from_secs(5), supervisor.wait_cache_synced())
        .await
        .expect("the reflectors synced");
    assert!(supervisor.cache_synced());
    assert_eq!(api.watch_versions("pods"), vec!["1".to_owned()]);

    let stop = Arc::new(AtomicBool::new(false));
    let saw_unsynced = Arc::new(AtomicBool::new(false));
    let sampler_supervisor = Arc::clone(&supervisor);
    let sampler_stop = Arc::clone(&stop);
    let sampler_flag = Arc::clone(&saw_unsynced);
    let sampler = tokio::spawn(async move {
        while !sampler_stop.load(Ordering::SeqCst) {
            if !sampler_supervisor.cache_synced() {
                sampler_flag.store(true, Ordering::SeqCst);
            }
            tokio::task::yield_now().await;
        }
    });

    // The first segment changes the cache through every update event and then
    // closes normally; the resumed watch must start at the last object version.
    for (event_type, version) in [("ADDED", "10"), ("MODIFIED", "11"), ("DELETED", "12")] {
        api.send_event(
            "pods",
            json!({
                "type": event_type,
                "object": pod_version("foreign-pod", version),
            }),
        );
    }
    api.close_watches("pods");
    wait_until(
        || api.watch_versions("pods").len() >= 2,
        "the resumed watch after update events",
    )
    .await;
    assert_eq!(
        api.watch_versions("pods"),
        vec!["1".to_owned(), "12".to_owned()],
        "the resumed watch must resume from the last object resource version"
    );

    // A bookmark advances the resume point without an object event.
    api.send_event("pods", bookmark_event("pods", "13"));
    api.close_watches("pods");
    wait_until(
        || api.watch_versions("pods").len() >= 3,
        "the watch resumed from the bookmark",
    )
    .await;
    stop.store(true, Ordering::SeqCst);
    sampler.await.expect("the sampler joins");

    assert!(
        !saw_unsynced.load(Ordering::SeqCst),
        "a healthy watch EOF must keep the cache synced"
    );
    assert!(supervisor.cache_synced());
    assert_eq!(
        api.watch_versions("pods"),
        vec!["1".to_owned(), "12".to_owned(), "13".to_owned()],
        "the bookmark must become the next watch's resource version"
    );
    assert_eq!(
        api.lists("pods"),
        1,
        "a healthy watch resumption must not relist the namespace"
    );
}

#[tokio::test(start_paused = true)]
async fn rapid_empty_watch_eofs_clear_readiness_and_back_off_without_spinning() {
    let api = WatchApi::new();
    api.close_new_watches("pods");
    let supervisor = Arc::new(Supervisor::new(
        api.client(),
        Config::new("neha-workers", TOKEN),
    ));
    supervisor.start_cache();
    for _ in 0..200 {
        settle().await;
        if api.lists("pods") >= 1 && api.watches("pods") >= 1 && !supervisor.cache_synced() {
            break;
        }
    }
    assert!(api.lists("pods") >= 1, "the pod reflector listed");
    assert!(api.watches("pods") >= 1, "the pod reflector opened a watch");
    assert!(
        !supervisor.cache_synced(),
        "a 0ms empty watch EOF must clear readiness immediately"
    );
    let lists_before = api.lists("pods");
    tokio::time::advance(Duration::from_millis(100)).await;
    settle().await;
    assert_eq!(
        api.lists("pods"),
        lists_before,
        "the reflector must back off before relisting"
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
    let lists_after = api.lists("pods");
    assert!(
        lists_after > lists_before,
        "the reflector must relist after the backoff"
    );
    assert!(
        lists_after <= lists_before + 3,
        "the reflector relisted {lists_after} times; a 0ms empty stream must not hot-spin"
    );
}

#[tokio::test]
async fn an_event_with_an_empty_resource_version_keeps_the_resume_point() {
    let api = WatchApi::new();
    let supervisor = Arc::new(Supervisor::new(
        api.client(),
        Config::new("neha-workers", TOKEN),
    ));
    supervisor.start_cache();
    tokio::time::timeout(Duration::from_secs(5), supervisor.wait_cache_synced())
        .await
        .expect("the reflectors synced");
    assert_eq!(api.watch_versions("pods"), vec!["1".to_owned()]);
    api.send_event(
        "pods",
        json!({
            "type": "ADDED",
            "object": pod_version("foreign-pod", "10"),
        }),
    );
    for event_type in ["MODIFIED", "DELETED"] {
        api.send_event(
            "pods",
            json!({
                "type": event_type,
                "object": pod_version("foreign-pod", ""),
            }),
        );
    }
    api.close_watches("pods");
    wait_until(
        || api.watch_versions("pods").len() >= 2,
        "the resumed watch after events with an empty resource version",
    )
    .await;
    assert_eq!(
        api.watch_versions("pods"),
        vec!["1".to_owned(), "10".to_owned()],
        "an empty event resource version must not overwrite the last seen version"
    );
    assert!(supervisor.cache_synced());
    assert_eq!(api.lists("pods"), 1);
}

#[tokio::test(start_paused = true)]
async fn an_expired_watch_keeps_the_250ms_backoff() {
    let api = WatchApi::new();
    let supervisor = Arc::new(Supervisor::new(
        api.client(),
        Config::new("neha-workers", TOKEN),
    ));
    supervisor.start_cache();
    supervisor.wait_cache_synced().await;
    for round in 1..=2 {
        let lists_before = api.lists("pods");
        api.expire_watches("pods");
        for _ in 0..200 {
            settle().await;
            if !supervisor.cache_synced() {
                break;
            }
        }
        assert!(
            !supervisor.cache_synced(),
            "round {round}: an expired watch must clear readiness"
        );
        assert_eq!(api.lists("pods"), lists_before);
        tokio::time::advance(Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(
            api.lists("pods"),
            lists_before,
            "round {round}: a 410 watch error must keep the 250ms backoff"
        );
        tokio::time::advance(Duration::from_millis(200)).await;
        settle().await;
        assert_eq!(
            api.lists("pods"),
            lists_before + 1,
            "round {round}: the reflector must relist once after the 250ms backoff"
        );
        for _ in 0..200 {
            settle().await;
            if supervisor.cache_synced() {
                break;
            }
        }
        assert!(
            supervisor.cache_synced(),
            "round {round}: the reflector must recover with a new watch"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_gone_watch_rejection_keeps_the_backoff_throttle() {
    let api = WatchApi::new();
    api.reject_watches("pods", 410);
    let supervisor = Arc::new(Supervisor::new(
        api.client(),
        Config::new("neha-workers", TOKEN),
    ));
    supervisor.start_cache();
    for _ in 0..200 {
        settle().await;
        if api.lists("pods") >= 1 && api.watches("pods") >= 1 {
            break;
        }
    }
    assert_eq!(api.lists("pods"), 1);
    assert_eq!(api.watches("pods"), 1);
    assert!(!supervisor.cache_synced());
    for round in 1..=2 {
        let lists_before = api.lists("pods");
        tokio::time::advance(Duration::from_millis(100)).await;
        settle().await;
        assert_eq!(
            api.lists("pods"),
            lists_before,
            "round {round}: a 410 watch rejection must keep the 250ms backoff"
        );
        tokio::time::advance(Duration::from_millis(200)).await;
        settle().await;
        assert_eq!(
            api.lists("pods"),
            lists_before + 1,
            "round {round}: the reflector must retry once after the 250ms backoff"
        );
        assert_eq!(
            api.watches("pods"),
            api.lists("pods"),
            "round {round}: every relist must attempt a watch"
        );
    }
    assert!(!supervisor.cache_synced());
}
