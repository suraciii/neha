use super::*;
use std::sync::Arc;

use crate::docker::{DockerError, DockerMethod};
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio::sync::Notify;

const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";
const OTHER: &str = "01a22339-d491-72c4-96c4-aa076e308e2d";
/// A Computer that belongs to another deployment sharing the engine.
const FOREIGN: &str = "01a22339-d491-72c4-96c4-aa076e308e2c";
const SPACE: &str = "01a22339-d491-72c4-96c4-aa076e308e2f";
const IMAGE: &str = "neha-worker:test";
/// The id the fake engine reports after a pull, shaped like a real image
/// id so the create path is visibly using an id and not the tag.
const PULLED_IMAGE_ID: &str = "sha256:0123456789abcdef";
const SPACE_URL: &str = "http://host.docker.internal:8790";
const HOST: &str = "localhost:7337";
const TOKEN: &str = "computer-token";

struct Gate {
    reached: Notify,
    release: Notify,
}

/// Marks a Fake pull as aborted when its `stream` future is dropped before
/// the gate opens, which is what a cancelled task does.
struct AbortedPull<'a> {
    fake: &'a Fake,
    finished: bool,
}

impl AbortedPull<'_> {
    fn finished(mut self) {
        self.finished = true;
    }
}

impl Drop for AbortedPull<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.fake.state.lock().unwrap().pull_aborted = true;
        }
    }
}

/// The inspect answer for one image id, with the guard label unless the
/// test seeded an image that predates it.
fn image_answer(state: &FakeState, id: &str) -> Value {
    let labels = if let Some(labels) = state.image_labels.get(id) {
        labels.clone()
    } else if state.unlabelled_images.contains(id) {
        json!({})
    } else {
        json!({WORKER_EGRESS_GUARD_LABEL: WORKER_EGRESS_GUARD_LABEL_VALUE})
    };
    let mut config = json!({"Labels": labels});
    if let Some(volumes) = state.image_volumes.get(id) {
        config["Volumes"] = Value::Object(
            volumes
                .iter()
                .map(|path| (path.clone(), json!({})))
                .collect(),
        );
    }
    json!({"Id": id, "Config": config})
}

#[derive(Default)]
struct FakeState {
    calls: Vec<DockerRequest>,
    containers: Vec<Value>,
    images: HashMap<String, String>,
    /// Scripted `/images/{name}/json` answers, consumed in order before the
    /// seeded image map. A `None` answers 404 exactly like an absent image.
    image_inspect_answers: std::collections::VecDeque<Option<String>>,
    /// Volume name to its labels, as `GET /volumes` reports them.
    volumes: HashMap<String, Value>,
    next_id: u64,
    helper_status: i64,
    pull_error: Option<String>,
    /// Whether a completed pull actually stores the image, as a real engine
    /// does.
    pull_leaves_image: bool,
    /// Whether a gated pull future was dropped before its gate opened.
    pull_aborted: bool,
    image_error: Option<u16>,
    /// Whether the next started container exits immediately, as a failed
    /// Worker startup guard does.
    start_exits: bool,
    /// Image ids whose inspect answer carries no egress-guard label, as an
    /// image built before the guard does.
    unlabelled_images: std::collections::HashSet<String>,
    /// Image-declared volumes by resolved image id.
    image_volumes: HashMap<String, Vec<String>>,
    /// Image-declared labels by resolved image id.
    image_labels: HashMap<String, Value>,
    /// The answer the next `/volumes/create` returns instead of storing
    /// the requested volume, as when another caller created the name first.
    volume_create_response: Option<Value>,
    /// The answer the next `GET /volumes/{name}` returns, as when the
    /// engine is temporarily unavailable.
    volume_inspect_error: Option<u16>,
    /// Panic when the next reset helper container is created, as a bug in
    /// an earlier step of the Supervisor's clear would.
    panic_on_reset_helper: bool,
    /// When set, `GET /containers/json` fails with this HTTP status, as a
    /// transient daemon error during a reconcile does.
    container_list_error: Option<u16>,
}

struct Fake {
    state: Mutex<FakeState>,
    block_create: Mutex<Option<Arc<Gate>>>,
    block_pull: Mutex<Option<Arc<Gate>>>,
    block_image_inspect: Mutex<Option<Arc<Gate>>>,
    block_container_list: Mutex<Option<Arc<Gate>>>,
    block_running_inspect: Mutex<Option<Arc<Gate>>>,
}

impl Fake {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeState {
                helper_status: 0,
                pull_leaves_image: true,
                ..FakeState::default()
            }),
            block_create: Mutex::new(None),
            block_pull: Mutex::new(None),
            block_image_inspect: Mutex::new(None),
            block_container_list: Mutex::new(None),
            block_running_inspect: Mutex::new(None),
        })
    }

    fn calls(&self) -> Vec<DockerRequest> {
        self.state.lock().unwrap().calls.clone()
    }

    fn calls_matching(&self, fragment: &str) -> Vec<DockerRequest> {
        self.calls()
            .into_iter()
            .filter(|call| call.path.contains(fragment))
            .collect()
    }

    fn seed_image(&self, image: &str, id: &str) {
        self.state
            .lock()
            .unwrap()
            .images
            .insert(image.to_owned(), id.to_owned());
    }

    /// Seeds an image built before the egress guard: it exists, but its
    /// inspect answer has no guard label.
    fn seed_image_without_guard(&self, image: &str, id: &str) {
        let mut state = self.state.lock().unwrap();
        state.images.insert(image.to_owned(), id.to_owned());
        state.unlabelled_images.insert(id.to_owned());
    }

    fn seed_image_volumes(&self, image: &str, id: &str, paths: &[&str]) {
        let mut state = self.state.lock().unwrap();
        state.images.insert(image.to_owned(), id.to_owned());
        state.image_volumes.insert(
            id.to_owned(),
            paths.iter().map(|path| (*path).to_owned()).collect(),
        );
    }

    fn seed_image_labels(&self, image: &str, id: &str, labels: Value) {
        let mut state = self.state.lock().unwrap();
        state.images.insert(image.to_owned(), id.to_owned());
        state.image_labels.insert(id.to_owned(), labels);
    }

    fn push_container(&self, info: Value) {
        self.state.lock().unwrap().containers.push(info);
    }

    /// Seeds a Worker whose configuration matches the registered Space.
    fn seed_worker(&self, computer: &str, running: bool, image_id: &str) {
        self.push_container(worker_info(computer, None, running, image_id));
    }

    /// Seeds a Worker in a specific Docker state (`created`, `restarting`, ...).
    fn seed_worker_in_state(&self, computer: &str, state: &str) {
        let mut info = worker_info(computer, None, state == "running", "image-sha");
        info["State"]["Status"] = json!(state);
        self.push_container(info);
    }

    /// Moves a seeded Worker to `exited`, as a crashed container does.
    fn crash_worker(&self, computer: &str) {
        let name = format!("/{}", container_name(computer));
        let mut state = self.state.lock().unwrap();
        let container = state
            .containers
            .iter_mut()
            .find(|info| info.get("Name").and_then(Value::as_str) == Some(name.as_str()))
            .expect("the seeded worker exists");
        container["State"]["Running"] = json!(false);
        container["State"]["Status"] = json!("exited");
    }

    /// Makes `GET /containers/json` fail with the given HTTP status.
    fn fail_container_list(&self, status: u16) {
        self.state.lock().unwrap().container_list_error = Some(status);
    }

    fn seed_space_worker(&self, space_id: &str, computer: &str, running: bool, image_id: &str) {
        self.push_container(worker_info(computer, Some(space_id), running, image_id));
    }

    /// Seeds a reset helper container the way an earlier Supervisor left
    /// one behind: a distinct container name, the reset labels, and the
    /// Workspace mount that would make Docker refuse to remove the volume.
    fn seed_reset_helper(&self, space_id: Option<&str>, computer: &str) {
        let volume = crate::worker::volume_name("neha-local-ws", space_id, computer);
        let mut labels = json!({
            crate::worker::RESET_HELPER_LABEL: crate::worker::RESET_HELPER_LABEL_VALUE,
            crate::worker::RESET_COMPUTER_LABEL: computer,
            LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
        });
        if let Some(space_id) = space_id {
            labels["neha.space_id"] = json!(space_id);
        }
        let mut state = self.state.lock().unwrap();
        state.next_id += 1;
        let id = format!("reset-helper-{}", state.next_id);
        let name = format!("/neha-worker-reset-{computer}-{}", state.next_id);
        state.containers.push(json!({
            "Id": id,
            "Name": name,
            "Config": {"Labels": labels},
            "HostConfig": {
                "Mounts": [{"Type": "volume", "Source": volume, "Target": "/workspace"}],
            },
            "State": {"Running": false},
        }));
    }

    /// Makes the next reset helper creation panic, like a bug mid-clear.
    fn panic_on_next_reset_helper(&self) {
        self.state.lock().unwrap().panic_on_reset_helper = true;
    }

    fn seed_volume_labels(&self, name: &str, labels: Value) {
        self.state
            .lock()
            .unwrap()
            .volumes
            .insert(name.to_owned(), labels);
    }

    /// Seeds a volume with no ownership labels, like one made by hand or by
    /// another deployment on the same engine.
    fn seed_volume(&self, name: &str) {
        self.seed_volume_labels(name, json!({}));
    }

    /// Seeds this Supervisor's Workspace volume for a Local Space Computer.
    fn seed_owned_volume(&self, computer: &str) {
        let name = volume_name("neha-local-ws", None, computer);
        let labels =
            serde_json::to_value(owner_labels(RuntimeMode::Local, computer, None)).unwrap();
        self.seed_volume_labels(&name, labels);
    }

    fn seed_space_volume(&self, space_id: &str, computer: &str) {
        let name = volume_name("neha-local-ws", Some(space_id), computer);
        let labels =
            serde_json::to_value(owner_labels(RuntimeMode::Local, computer, Some(space_id)))
                .unwrap();
        self.seed_volume_labels(&name, labels);
    }

    /// Seeds a Worker the way a containerized deployment labels one:
    /// `neha.worker=1` with no ownership marker, sharing this engine.
    fn seed_compose_worker(&self, computer: &str, running: bool) {
        let mut info = worker_info(computer, None, running, "image-sha");
        let labels = info
            .pointer_mut("/Config/Labels")
            .and_then(Value::as_object_mut)
            .expect("worker labels");
        labels.remove(LOCAL_OWNER_LABEL);
        self.push_container(info);
    }

    /// Seeds a Space-labeled Worker without this Supervisor's marker, as a
    /// containerized deployment on the same engine would leave it.
    fn seed_foreign_space_worker(&self, space_id: &str, computer: &str, running: bool) {
        let mut info = worker_info(computer, Some(space_id), running, "image-sha");
        let labels = info
            .pointer_mut("/Config/Labels")
            .and_then(Value::as_object_mut)
            .expect("worker labels");
        labels.remove(LOCAL_OWNER_LABEL);
        self.push_container(info);
    }

    /// Seeds a Space-labeled Workspace volume without this Supervisor's
    /// marker.
    fn seed_foreign_space_volume(&self, space_id: &str, computer: &str) {
        let name = volume_name("neha-local-ws", Some(space_id), computer);
        let labels = json!({
            "neha.worker": "1",
            "neha.computer": computer,
            "neha.space_id": space_id,
        });
        self.state.lock().unwrap().volumes.insert(name, labels);
    }

    fn gate_create(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: Notify::new(),
            release: Notify::new(),
        });
        *self.block_create.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    fn gate_pull(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: Notify::new(),
            release: Notify::new(),
        });
        *self.block_pull.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    fn gate_image_inspect(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: Notify::new(),
            release: Notify::new(),
        });
        *self.block_image_inspect.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    /// Pauses the next container list after it captured its snapshot, so a
    /// test can change the active set while a reconcile awaits Docker.
    fn gate_container_list(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: Notify::new(),
            release: Notify::new(),
        });
        *self.block_container_list.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    /// Pauses the next inspect of a running container after it captured
    /// its answer, as when a start is still inside its egress guard.
    fn gate_running_inspect(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: Notify::new(),
            release: Notify::new(),
        });
        *self.block_running_inspect.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    fn clear_image_inspect_gate(&self) {
        *self.block_image_inspect.lock().unwrap() = None;
    }

    /// Makes the next start leave the container exited, as a failed
    /// startup guard does.
    fn fail_next_start(&self) {
        self.state.lock().unwrap().start_exits = true;
    }

    fn script_image_inspect(&self, answers: impl IntoIterator<Item = Option<String>>) {
        self.state
            .lock()
            .unwrap()
            .image_inspect_answers
            .extend(answers);
    }

    /// Makes the next volume inspect fail, as an engine error does.
    fn fail_next_volume_inspect(&self, status: u16) {
        self.state.lock().unwrap().volume_inspect_error = Some(status);
    }

    fn handle(&self, request: &DockerRequest) -> Result<Value, DockerError> {
        let path = request.path.as_str();
        if let Some(name) = path
            .strip_prefix("/containers/")
            .and_then(|rest| rest.strip_suffix("/json"))
        {
            let name = format!("/{}", decode(name));
            let state = self.state.lock().unwrap();
            return match state
                .containers
                .iter()
                .find(|info| info.get("Name").and_then(Value::as_str) == Some(name.as_str()))
            {
                Some(info) => Ok(info.clone()),
                None => Err(DockerError::http(request, 404, "no such container")),
            };
        }
        if path.starts_with("/containers/create") {
            let mut state = self.state.lock().unwrap();
            let name = path
                .split_once("name=")
                .map(|(_, name)| decode(name))
                .unwrap_or_default();
            if state
                .containers
                .iter()
                .any(|info| info.get("Name").and_then(Value::as_str) == Some(&format!("/{name}")))
            {
                return Err(DockerError::http(request, 409, "name in use"));
            }
            let body = request.body.clone().unwrap_or(Value::Null);
            let image = body
                .get("Image")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let image_id = state
                .images
                .get(image)
                .or_else(|| state.images.values().find(|id| id.as_str() == image))
                .cloned()
                .unwrap_or_else(|| format!("unknown-{image}"));
            state.next_id += 1;
            let id = format!("container-{}", state.next_id);
            state.containers.push(json!({
                "Id": id,
                "Name": format!("/{name}"),
                "Image": image_id,
                "Config": {
                    "Image": image,
                    "User": body.get("User").cloned(),
                    "Labels": body.get("Labels").cloned().unwrap_or(json!({})),
                    "Env": body.get("Env").cloned().unwrap_or(json!([])),
                    "WorkingDir": body.get("WorkingDir").cloned(),
                    "Entrypoint": body.get("Entrypoint").cloned(),
                    "Cmd": body.get("Cmd").cloned(),
                    "Healthcheck": body.get("Healthcheck").cloned(),
                },
                "State": {"Running": false},
                "HostConfig": body.get("HostConfig").cloned().unwrap_or(Value::Null),
            }));
            return Ok(json!({"Id": id}));
        }
        if let Some(id) = path
            .strip_prefix("/containers/")
            .and_then(|rest| rest.strip_suffix("/start"))
        {
            let mut state = self.state.lock().unwrap();
            let exits = state.start_exits;
            let container = state
                .containers
                .iter_mut()
                .find(|info| info.get("Id").and_then(Value::as_str) == Some(id))
                .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
            container["State"]["Running"] = json!(!exits);
            if exits {
                container["State"]["ExitCode"] = json!(1);
            }
            return Ok(Value::Null);
        }
        // Every stop carries the Supervisor's graceful-stop timeout; an
        // untimed stop falls through to the unexpected-request answer so a
        // regression fails the test that relied on Docker's default.
        if let Some(id) = path
            .strip_prefix("/containers/")
            .and_then(|rest| rest.strip_suffix("/stop?t=3"))
        {
            let mut state = self.state.lock().unwrap();
            let container = state
                .containers
                .iter_mut()
                .find(|info| info.get("Id").and_then(Value::as_str) == Some(id))
                .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
            container["State"]["Running"] = json!(false);
            return Ok(Value::Null);
        }
        if let Some(id) = path
            .strip_prefix("/containers/")
            .and_then(|rest| rest.strip_suffix("/wait"))
        {
            let status = self.state.lock().unwrap().helper_status;
            let _ = id;
            return Ok(json!({"StatusCode": status}));
        }
        if let Some(id) = path.strip_prefix("/containers/").and_then(|rest| {
            rest.split_once('?')
                .filter(|(_, query)| *query == "force=1")
                .map(|(id, _)| id)
        }) {
            let mut state = self.state.lock().unwrap();
            let before = state.containers.len();
            state
                .containers
                .retain(|info| info.get("Id").and_then(Value::as_str) != Some(id));
            return if state.containers.len() == before {
                Err(DockerError::http(request, 404, "no such container"))
            } else {
                Ok(Value::Null)
            };
        }
        if path.starts_with("/containers/json") {
            let wanted = label_filter(path);
            let state = self.state.lock().unwrap();
            if let Some(status) = state.container_list_error {
                return Err(DockerError::http(request, status, "container list failed"));
            }
            let list: Vec<Value> = state
                .containers
                .iter()
                .filter(|info| {
                    wanted.iter().all(|wanted| {
                        let Some((key, value)) = wanted.split_once('=') else {
                            return false;
                        };
                        info.pointer("/Config/Labels")
                            .and_then(|labels| labels.get(key))
                            .and_then(Value::as_str)
                            == Some(value)
                    })
                })
                .map(|info| {
                    let current = info
                        .pointer("/State/Status")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if info.pointer("/State/Running").and_then(Value::as_bool) == Some(true)
                            {
                                "running".to_owned()
                            } else {
                                "exited".to_owned()
                            }
                        });
                    json!({
                        "Id": info.get("Id"),
                        "Labels": info.pointer("/Config/Labels"),
                        "State": current,
                    })
                })
                .collect();
            return Ok(Value::Array(list));
        }
        if let Some(image) = path
            .strip_prefix("/images/")
            .and_then(|rest| rest.strip_suffix("/json"))
        {
            let mut state = self.state.lock().unwrap();
            if let Some(answer) = state.image_inspect_answers.pop_front() {
                return match answer {
                    Some(id) => Ok(image_answer(&state, &id)),
                    None => Err(DockerError::http(request, 404, "no such image")),
                };
            }
            if let Some(status) = state.image_error {
                return Err(DockerError::http(request, status, "image inspect failed"));
            }
            let name = decode(image);
            let id = state.images.get(&name).or_else(|| {
                state
                    .images
                    .iter()
                    .find(|(_, id)| id.as_str() == name.as_str())
                    .map(|(_, id)| id)
            });
            return match id {
                Some(id) => Ok(image_answer(&state, id)),
                // Tests seed container image ids directly; a real engine
                // has an inspect answer for every image id it holds, and
                // answers those with the guard label unless the test
                // marked the image as built before the guard.
                None if name.starts_with("sha256:") => Ok(image_answer(&state, name.as_str())),
                None => Err(DockerError::http(request, 404, "no such image")),
            };
        }
        if path == "/volumes/create" {
            let mut state = self.state.lock().unwrap();
            if let Some(existing) = state.volume_create_response.take() {
                // Docker returns a same-named volume unchanged; the answer
                // names whoever created it.
                return Ok(existing);
            }
            let body = request.body.clone().unwrap_or(Value::Null);
            let name = body
                .get("Name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let labels = body.get("Labels").cloned().unwrap_or(json!({}));
            state.volumes.insert(name.clone(), labels.clone());
            return Ok(json!({"Name": name, "Labels": labels}));
        }
        if path.starts_with("/volumes?filters=") {
            let wanted = label_filter(path);
            let state = self.state.lock().unwrap();
            let volumes: Vec<Value> = state
                .volumes
                .iter()
                .filter(|(_, labels)| {
                    wanted.iter().all(|wanted| {
                        let Some((key, value)) = wanted.split_once('=') else {
                            return false;
                        };
                        labels.get(key).and_then(Value::as_str) == Some(value)
                    })
                })
                .map(|(name, labels)| json!({"Name": name, "Labels": labels}))
                .collect();
            return Ok(json!({"Volumes": volumes}));
        }
        if request.method == DockerMethod::Get
            && let Some(name) = path.strip_prefix("/volumes/")
        {
            let name = decode(name);
            let mut state = self.state.lock().unwrap();
            if let Some(status) = state.volume_inspect_error.take() {
                return Err(DockerError::http(request, status, "scripted volume error"));
            }
            return match state.volumes.get(&name) {
                Some(labels) => Ok(json!({"Name": name, "Labels": labels})),
                None => Err(DockerError::http(request, 404, "no such volume")),
            };
        }
        if let Some(name) = path
            .strip_prefix("/volumes/")
            .and_then(|rest| rest.strip_suffix("?force=1"))
        {
            let mut state = self.state.lock().unwrap();
            let name = decode(name);
            if state.containers.iter().any(|info| {
                info.pointer("/HostConfig/Mounts")
                    .and_then(Value::as_array)
                    .is_some_and(|mounts| {
                        mounts.iter().any(|mount| {
                            mount.get("Source").and_then(Value::as_str) == Some(name.as_str())
                        })
                    })
            }) {
                return Err(DockerError::http(request, 409, "volume is in use"));
            }
            return if state.volumes.remove(&name).is_some() {
                Ok(Value::Null)
            } else {
                Err(DockerError::http(request, 404, "no such volume"))
            };
        }
        Err(DockerError::http(request, 500, "unexpected request"))
    }
}

impl Docker for Fake {
    fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>> {
        Box::pin(async move {
            self.state.lock().unwrap().calls.push(request.clone());
            let panics =
                {
                    let state = self.state.lock().unwrap();
                    state.panic_on_reset_helper
                        && request.path.starts_with("/containers/create")
                        && request.body.as_ref().and_then(|body| {
                            body.pointer("/Labels/neha.reset").and_then(Value::as_str)
                        }) == Some("1")
                };
            if panics {
                panic!("injected reset helper creation failure");
            }
            if request.path.starts_with("/images/") && request.path.ends_with("/json") {
                let inspect_gate = { self.block_image_inspect.lock().unwrap().clone() };
                if let Some(gate) = inspect_gate {
                    gate.reached.notify_one();
                    gate.release.notified().await;
                }
            }
            if request.path.starts_with("/containers/create") {
                let gate = self.block_create.lock().unwrap().clone();
                if let Some(gate) = gate {
                    gate.reached.notify_one();
                    gate.release.notified().await;
                }
            }
            let result = self.handle(&request);
            if request.path.starts_with("/containers/json") {
                let gate = self.block_container_list.lock().unwrap().take();
                if let Some(gate) = gate {
                    gate.reached.notify_one();
                    gate.release.notified().await;
                }
            }
            if request.path.starts_with("/containers/")
                && request.path.ends_with("/json")
                && result.as_ref().is_ok_and(|info| {
                    info.pointer("/State/Running").and_then(Value::as_bool) == Some(true)
                })
            {
                let gate = self.block_running_inspect.lock().unwrap().take();
                if let Some(gate) = gate {
                    gate.reached.notify_one();
                    gate.release.notified().await;
                }
            }
            result
        })
    }

    fn stream<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<(), DockerError>> {
        Box::pin(async move {
            let failure = {
                let mut state = self.state.lock().unwrap();
                state.calls.push(request.clone());
                state.pull_error.clone()
            };
            let pull_gate = { self.block_pull.lock().unwrap().clone() };
            if let Some(gate) = pull_gate {
                gate.reached.notify_one();
                let aborted = AbortedPull {
                    fake: self,
                    finished: false,
                };
                gate.release.notified().await;
                aborted.finished();
            }
            if let Some(message) = failure {
                return Err(DockerError::stream(&request, &message));
            }
            if !self.state.lock().unwrap().pull_leaves_image {
                return Ok(());
            }
            let (from_image, tag) = pull_components(&request.path);
            let reference = match tag {
                Some(tag) => format!("{from_image}:{tag}"),
                None => from_image,
            };
            self.state
                .lock()
                .unwrap()
                .images
                .insert(reference, PULLED_IMAGE_ID.to_owned());
            Ok(())
        })
    }
}

/// Builds a Worker inspect answer whose configuration matches the test Space.
fn worker_info(computer: &str, space_id: Option<&str>, running: bool, image_id: &str) -> Value {
    let resources = crate::config::Resources::default();
    let mut labels = json!({
        "neha.worker": "1",
        "neha.computer": computer,
        LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
    });
    if let Some(space_id) = space_id {
        labels["neha.space_id"] = json!(space_id);
    }
    json!({
        "Id": format!("seeded-{}", container_name(computer)),
        "Name": format!("/{}", container_name(computer)),
        "Image": image_id,
        "Config": {
            "Image": IMAGE,
            "User": crate::worker::WORKER_USER,
            "Labels": labels,
            "Env": [
                format!("NEHA_WORKER_SPACE_URL={SPACE_URL}"),
                format!("NEHA_WORKER_HOST={HOST}"),
                format!("NEHA_WORKER_COMPUTER={computer}"),
                format!("NEHA_WORKER_TOKEN={TOKEN}"),
                "NEHA_WORKER_WORKING_DIR=/workspace".to_owned(),
                // Docker adds the image's environment to every container;
                // it is not a Worker setting and must not look like drift.
                "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_owned(),
            ],
            "WorkingDir": "/workspace",
        },
        "State": {"Running": running},
        "HostConfig": {
            "Mounts": [{
                "Type": "volume",
                "Source": volume_name("neha-local-ws", space_id, computer),
                "Target": "/workspace",
            }],
            "ReadonlyRootfs": true,
            "Tmpfs": {"/tmp": crate::worker::WORKER_TMPFS_OPTIONS},
            "CapDrop": ["ALL"],
            "SecurityOpt": ["no-new-privileges"],
            "Memory": resources.memory_bytes,
            "NanoCpus": resources.nano_cpus,
            "PidsLimit": resources.pids_limit,
            "ShmSize": resources.shm_bytes,
            "NetworkMode": "bridge",
            "ExtraHosts": ["host.docker.internal:host-gateway"],
            "Init": true,
            "RestartPolicy": {"Name": "no"},
        },
    })
}

fn pull_components(path: &str) -> (String, Option<String>) {
    let mut from_image = String::new();
    let mut tag = None;
    for pair in path
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or("")
        .split('&')
    {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "fromImage" => from_image = decode(value),
            "tag" => tag = Some(decode(value)),
            _ => {}
        }
    }
    (from_image, tag)
}

fn label_filter(path: &str) -> Vec<String> {
    let Some((_, encoded)) = path.split_once("filters=") else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&decode(encoded)) else {
        return Vec::new();
    };
    value
        .get("label")
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn decode(value: &str) -> String {
    let mut output = Vec::new();
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16).unwrap_or(0) as u8;
            let low = (bytes[index + 2] as char).to_digit(16).unwrap_or(0) as u8;
            output.push((high << 4) | low);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output).unwrap()
}

fn supervisor(fake: Arc<Fake>, registered: bool) -> Arc<Supervisor> {
    supervisor_with_limits(fake, registered, None, None)
}

fn supervisor_with_limits(
    fake: Arc<Fake>,
    registered: bool,
    max_active: Option<usize>,
    max_queue: Option<usize>,
) -> Arc<Supervisor> {
    supervisor_with_settings(
        fake,
        registered,
        None,
        "ghcr.io/suraciii/neha-worker".parse().unwrap(),
        max_active,
        max_queue,
    )
}

fn supervisor_with_settings(
    fake: Arc<Fake>,
    registered: bool,
    worker_bin: Option<WorkerBin>,
    image_allowlist: WorkerImageAllowlist,
    max_active: Option<usize>,
    max_queue: Option<usize>,
) -> Arc<Supervisor> {
    let registration = Arc::new(RwLock::new(None));
    let supervisor = Arc::new(Supervisor::new(
        fake,
        Settings {
            mode: RuntimeMode::Local,
            image: IMAGE.to_owned(),
            worker_bin,
            image_allowlist,
            pull_missing: true,
            storage: StorageBackend::PerComputerVolume {
                volume_prefix: "neha-local-ws".to_owned(),
            },
            network: "bridge".to_owned(),
            egress: None,
            extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
            bridge_port: 8790,
            space_url: None,
            public_host: None,
            resources: crate::config::Resources::default(),
            max_active,
            max_queue,
        },
        registration,
    ));
    if registered {
        supervisor.register_space(SPACE_URL, HOST).unwrap();
    }
    supervisor
}

fn standalone_supervisor(
    fake: Arc<Fake>,
    max_active: Option<usize>,
    max_queue: Option<usize>,
) -> Arc<Supervisor> {
    Arc::new(
        Supervisor::new(
            fake,
            Settings {
                mode: RuntimeMode::Standalone,
                image: IMAGE.to_owned(),
                worker_bin: None,
                image_allowlist: neha::cluster::WorkerImageAllowlist::default(),
                pull_missing: false,
                storage: StorageBackend::HostBind {
                    host_data_dir: PathBuf::from("/tmp/neha-test-host-data"),
                    workspaces_dir: PathBuf::from("/workspaces"),
                    spaces_dir: PathBuf::from("/spaces"),
                },
                network: "neha-workers".to_owned(),
                egress: Some(EgressMode::Auto),
                extra_hosts: Vec::new(),
                bridge_port: 0,
                space_url: Some("http://space:7337".to_owned()),
                public_host: None,
                resources: crate::config::Resources::default(),
                max_active,
                max_queue,
            },
            Arc::new(RwLock::new(None)),
        )
        .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
    )
}

/// Waits until a pull reaches a state, letting the spawned task run.
async fn wait_for_pull(
    supervisor: &Supervisor,
    image: &str,
    done: impl Fn(&ImagePull) -> bool,
) -> ImagePull {
    for _ in 0..10_000 {
        if let Some(state) = supervisor.image_pulls.lock().await.get(image).cloned()
            && done(&state)
        {
            return state;
        }
        tokio::task::yield_now().await;
    }
    panic!("the image pull for {image:?} did not reach the expected state");
}

/// Ages a recorded pull failure past its cooldown without sleeping.
async fn expire_pull_failure(supervisor: &Supervisor, image: &str) {
    let mut pulls = supervisor.image_pulls.lock().await;
    match pulls.get_mut(image) {
        Some(ImagePull::Failed { at, .. }) => {
            *at = Instant::now() - (IMAGE_PULL_FAILURE_COOLDOWN + Duration::from_secs(1));
        }
        other => panic!("no failed pull for {image:?}: {other:?}"),
    }
}

/// Waits until the fake engine stores the Worker image.
async fn wait_for_engine_image(fake: &Fake) {
    for _ in 0..10_000 {
        if fake.state.lock().unwrap().images.contains_key(IMAGE) {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the fake engine never stored {IMAGE:?}");
}

fn workspace(computer: &str) -> String {
    format!("workspaces/{computer}")
}

async fn ensure(supervisor: &Supervisor, computer: &str) -> Result<String, Error> {
    ensure_with_image(supervisor, computer, None).await
}

async fn ensure_with_image(
    supervisor: &Supervisor,
    computer: &str,
    image: Option<&str>,
) -> Result<String, Error> {
    let workspace = workspace(computer);
    supervisor
        .ensure_worker(
            CreateWorker {
                computer,
                workspace: &workspace,
                space_id: None,
                public_host: None,
                token: TOKEN,
                image,
            },
            0,
        )
        .await
}

#[tokio::test]
async fn an_unregistered_create_is_retryable() {
    let fake = Fake::new();
    let supervisor = supervisor(fake, false);
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await,
        Err(Error::Unregistered)
    ));
}

#[tokio::test]
async fn a_missing_local_image_pulls_in_the_background_and_the_next_create_uses_it() {
    let fake = Fake::new();
    let gate = fake.gate_pull();
    let supervisor = supervisor(Arc::clone(&fake), true);

    // The first create finds no image, starts one pull, and answers the
    // wait without creating a volume or a container.
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(matches!(error, Error::ImagePulling), "{error:?}");
    gate.reached.notified().await;
    assert_eq!(fake.calls_matching("/images/create").len(), 1);

    // A second create while the pull runs reuses that pull and still
    // touches nothing.
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(matches!(error, Error::ImagePulling), "{error:?}");
    assert_eq!(
        fake.calls_matching("/images/create").len(),
        1,
        "one pull per image reference"
    );
    assert!(fake.calls_matching("/volumes/create").is_empty());
    assert!(fake.calls_matching("/containers/create").is_empty());
    assert!(fake.state.lock().unwrap().containers.is_empty());

    // The pull finishes; the next create inspects the image and names the
    // id that inspect reported.
    gate.release.notify_one();
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Ready)
    })
    .await;
    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, "container-1");
    assert_eq!(fake.calls_matching("/images/create").len(), 1);
    assert_eq!(
        fake.calls_matching("/containers/create").len(),
        1,
        "only the request after the pull creates a container"
    );
    let volume = fake.calls_matching("/volumes/create").pop().unwrap();
    assert_eq!(
        volume.body.as_ref().unwrap()["Name"],
        format!("neha-local-ws-{COMPUTER}")
    );
    let create = fake.calls_matching("/containers/create").pop().unwrap();
    let body = create.body.as_ref().unwrap();
    assert_eq!(body["Labels"]["neha.computer"], COMPUTER);
    assert_eq!(body["Labels"][LOCAL_OWNER_LABEL], LOCAL_OWNER_VALUE);
    assert_eq!(body["HostConfig"]["Mounts"][0]["Type"], "volume");
    assert_eq!(
        body["Image"], PULLED_IMAGE_ID,
        "the create names the id the post-pull inspect reported"
    );
    let created = &fake.state.lock().unwrap().containers;
    assert_eq!(
        created[0]["Image"], PULLED_IMAGE_ID,
        "the container is created from the image the post-pull inspect named"
    );
}

#[tokio::test]
async fn an_image_still_missing_after_a_pull_is_a_readable_failure_that_leaves_nothing() {
    let fake = Fake::new();
    fake.state.lock().unwrap().pull_leaves_image = false;
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Failed { .. })
    })
    .await;
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(
        matches!(&error, Error::ImagePullFailed(message) if message.contains("still reports no image")),
        "{error:?}"
    );
    assert_eq!(
        error.status(),
        axum::http::StatusCode::BAD_GATEWAY,
        "the Space receives a 502 it can report"
    );
    assert!(fake.calls_matching("/volumes/create").is_empty());
    assert!(fake.calls_matching("/containers/create").is_empty());
    assert!(fake.state.lock().unwrap().containers.is_empty());
    assert!(fake.state.lock().unwrap().volumes.is_empty());
}

#[tokio::test]
async fn ensure_does_not_pull_an_image_that_is_present() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    ensure(&supervisor, COMPUTER).await.unwrap();
    assert!(fake.calls_matching("/images/create").is_empty());
    assert_eq!(fake.calls_matching("/images/").len(), 1);
    let create = fake.calls_matching("/containers/create").pop().unwrap();
    assert_eq!(
        create.body.unwrap()["Image"],
        "image-sha",
        "the create names the id the inspect reported"
    );
}

#[tokio::test]
async fn ensure_refuses_a_disallowed_image_before_any_docker_call() {
    let fake = Fake::new();
    let supervisor = supervisor_with_settings(
        Arc::clone(&fake),
        true,
        None,
        WorkerImageAllowlist::default(),
        None,
        None,
    );
    let error = ensure_with_image(&supervisor, COMPUTER, Some("evil.example/image:latest"))
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::BadRequest(ref message) if message.contains("not allowed")),
        "{error:?}"
    );
    assert!(
        fake.calls().is_empty(),
        "the allowlist is checked before Docker is touched"
    );
}

#[tokio::test]
async fn ensure_pulls_a_digest_reference_without_a_tag() {
    let fake = Fake::new();
    let supervisor = supervisor(Arc::clone(&fake), true);
    let image = format!("ghcr.io/suraciii/neha-worker@sha256:{}", "a".repeat(64));
    assert!(matches!(
        ensure_with_image(&supervisor, COMPUTER, Some(&image))
            .await
            .unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, &image, |state| {
        matches!(state, ImagePull::Ready)
    })
    .await;
    ensure_with_image(&supervisor, COMPUTER, Some(&image))
        .await
        .unwrap();
    let pulls = fake.calls_matching("/images/create");
    assert_eq!(pulls.len(), 1);
    assert_eq!(
        pulls[0].path,
        format!("/images/create?fromImage={}", encode_query(&image))
    );
    assert!(!pulls[0].path.contains("tag="));
    let create = fake.calls_matching("/containers/create").pop().unwrap();
    assert_eq!(create.body.unwrap()["Image"], PULLED_IMAGE_ID);
}

#[tokio::test]
async fn a_failed_pull_answers_readably_and_leaves_nothing() {
    let fake = Fake::new();
    fake.state.lock().unwrap().pull_error =
        Some("unauthorized: authentication required".to_owned());
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Failed { .. })
    })
    .await;
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(
        matches!(&error, Error::ImagePullFailed(message) if message.contains("authentication required")),
        "{error:?}"
    );
    assert_eq!(error.status(), axum::http::StatusCode::BAD_GATEWAY);
    // The pull is per image reference, so another Computer waiting on the
    // same image sees the same recorded failure without a second pull.
    let shared = ensure(&supervisor, OTHER).await.unwrap_err();
    assert!(
        matches!(&shared, Error::ImagePullFailed(message) if message.contains("authentication required")),
        "{shared:?}"
    );
    assert_eq!(fake.calls_matching("/images/create").len(), 1);
    assert!(fake.calls_matching("/volumes/create").is_empty());
    assert!(fake.calls_matching("/containers/create").is_empty());
    assert!(fake.state.lock().unwrap().containers.is_empty());
    assert!(fake.state.lock().unwrap().volumes.is_empty());

    // Once the cooldown ends, the next create starts a fresh pull instead
    // of keeping the old failure in front of the Space.
    expire_pull_failure(&supervisor, IMAGE).await;
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Failed { .. })
    })
    .await;
    assert_eq!(fake.calls_matching("/images/create").len(), 2);
}

#[tokio::test]
async fn a_failed_pull_keeps_the_stopped_worker_it_would_have_replaced() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, false, "old-image");
    fake.state.lock().unwrap().pull_error = Some("registry unreachable".to_owned());
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Failed { .. })
    })
    .await;
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(
        matches!(&error, Error::ImagePullFailed(message) if message.contains("registry unreachable")),
        "{error:?}"
    );
    assert_eq!(fake.state.lock().unwrap().containers.len(), 1);
    assert!(
        fake.calls_matching("/containers/")
            .iter()
            .all(|call| !call.path.contains("force=1")),
        "the stopped Worker is only removed after a successful pull"
    );
    assert!(fake.calls_matching("/containers/create").is_empty());
}

#[tokio::test]
async fn ensure_reuses_a_matching_worker_without_touching_docker() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, "image-sha");
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
    assert!(fake.calls_matching("/containers/create").is_empty());
    assert!(fake.calls_matching("/images/create").is_empty());
    assert!(
        fake.calls_matching("/containers/")
            .iter()
            .all(|call| !call.path.contains("force=1"))
    );
}

#[tokio::test]
async fn a_local_create_uses_one_image_observation_for_drift_and_the_replacement() {
    let fake = Fake::new();
    // The tag resolves to image-a on the single observed read; the image
    // map itself is empty, so any second read of the tag would answer 404
    // and drift the Worker into a replacement.
    fake.seed_worker(COMPUTER, false, "image-a");
    fake.script_image_inspect([Some("image-a".to_owned())]);
    let supervisor = supervisor(Arc::clone(&fake), true);

    let container = ensure(&supervisor, COMPUTER).await.unwrap();

    assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
    assert_eq!(
        fake.calls_matching("/images/").len(),
        1,
        "one create must observe the image once"
    );
    assert!(fake.calls_matching("/containers/create").is_empty());
    assert!(
        fake.calls_matching("/containers/")
            .iter()
            .all(|call| !call.path.contains("force=1")),
        "a moved or pruned tag must not delete the observed Worker"
    );
}

#[tokio::test]
async fn a_stale_absence_cannot_fail_a_pull_that_already_completed() {
    let fake = Fake::new();
    let pull_gate = fake.gate_pull();
    let supervisor = supervisor(Arc::clone(&fake), true);
    // One Computer starts the shared pull.
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    pull_gate.reached.notified().await;

    // Another Computer's inspect now holds the image decision gate and is
    // scripted to answer 404 after the pull stream has completed.
    let inspect_gate = fake.gate_image_inspect();
    fake.script_image_inspect([None]);
    let stale = tokio::spawn({
        let supervisor = Arc::clone(&supervisor);
        async move { ensure(&supervisor, OTHER).await }
    });
    inspect_gate.reached.notified().await;
    pull_gate.release.notify_one();
    wait_for_engine_image(&fake).await;
    fake.clear_image_inspect_gate();
    inspect_gate.release.notify_one();

    // The stale absence sees Pulling, never Ready: the successful pull is
    // not turned into a reported failure, and no second pull starts.
    assert!(matches!(
        stale.await.unwrap().unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Ready)
    })
    .await;
    assert_eq!(ensure(&supervisor, OTHER).await.unwrap(), "container-1");
    assert_eq!(
        fake.calls_matching("/images/create").len(),
        1,
        "one pull serves the completed image"
    );
}

#[tokio::test]
async fn a_present_inspect_leaves_a_running_pulls_registry_slot_alone() {
    let fake = Fake::new();
    let pull_gate = fake.gate_pull();
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    pull_gate.reached.notified().await;

    // Two present inspects arrive while the pull streams. Each create uses
    // the observed id and must leave the slot the pull task owns.
    fake.script_image_inspect([Some("seen-image".to_owned()), Some("seen-image".to_owned())]);
    ensure(&supervisor, COMPUTER).await.unwrap();
    ensure(&supervisor, COMPUTER).await.unwrap();
    assert!(matches!(
        supervisor.image_pulls.lock().await.get(IMAGE),
        Some(ImagePull::Pulling { .. })
    ));

    // The tag is gone now. The create waits for the running pull instead
    // of starting a second one against the same key.
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    assert_eq!(
        fake.calls_matching("/images/create").len(),
        1,
        "the running pull kept ownership of its registry entry"
    );
}

#[tokio::test]
async fn a_pruned_pulled_image_starts_one_new_pull_instead_of_a_recorded_failure() {
    let fake = Fake::new();
    let supervisor = supervisor(Arc::clone(&fake), true);
    // The first pull completes and a Worker is created from it.
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Ready)
    })
    .await;
    ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(fake.calls_matching("/images/create").len(), 1);

    // Docker prunes the tag behind the Supervisor's back. A fresh 404 next
    // to the completed pull is a new missing image, not a failed pull.
    fake.state.lock().unwrap().images.remove(IMAGE);
    let pull_gate = fake.gate_pull();
    let error = ensure(&supervisor, OTHER).await.unwrap_err();
    assert!(matches!(error, Error::ImagePulling), "{error:?}");
    pull_gate.reached.notified().await;
    assert_eq!(
        fake.calls_matching("/images/create").len(),
        2,
        "a pruned image starts exactly one new pull"
    );

    // That pull lands, and the next create succeeds from it.
    pull_gate.release.notify_one();
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Ready)
    })
    .await;
    assert_eq!(ensure(&supervisor, OTHER).await.unwrap(), "container-2");
}

#[tokio::test]
async fn ensure_replaces_a_stopped_worker_when_the_image_or_resources_changed() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, "new-image");
    fake.seed_worker(COMPUTER, false, "old-image");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, "container-1");
    assert_eq!(
        fake.calls_matching("/containers/")
            .iter()
            .filter(|call| call.path.contains("force=1"))
            .count(),
        1
    );
    assert_eq!(fake.calls_matching("/images/create").len(), 0);
}

#[tokio::test]
async fn ensure_rebuilds_a_stopped_worker_whose_space_origin_changed() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, "image-sha");
    let mut old = worker_info(COMPUTER, None, false, "image-sha");
    old["Config"]["Env"][0] = json!("NEHA_WORKER_SPACE_URL=http://host.docker.internal:40000");
    old["Config"]["Env"][1] = json!("NEHA_WORKER_HOST=localhost:7338");
    fake.push_container(old);
    let supervisor = supervisor(Arc::clone(&fake), true);

    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, "container-1");
    assert_eq!(
        fake.calls_matching("/containers/")
            .iter()
            .filter(|call| call.path.contains("force=1"))
            .count(),
        1
    );
    let create = fake.calls_matching("/containers/create").pop().unwrap();
    let body = create.body.unwrap();
    assert_eq!(
        body["Env"],
        json!([
            format!("NEHA_WORKER_SPACE_URL={SPACE_URL}"),
            format!("NEHA_WORKER_HOST={HOST}"),
            format!("NEHA_WORKER_COMPUTER={COMPUTER}"),
            format!("NEHA_WORKER_TOKEN={TOKEN}"),
            "NEHA_WORKER_WORKING_DIR=/workspace",
        ])
    );
    // The same Workspace volume is mounted, so the rebuild keeps its files.
    assert_eq!(
        body["HostConfig"]["Mounts"][0]["Source"],
        format!("neha-local-ws-{COMPUTER}")
    );
    let volume = fake.calls_matching("/volumes/create").pop().unwrap();
    assert_eq!(
        volume.body.unwrap()["Name"],
        format!("neha-local-ws-{COMPUTER}")
    );
}

#[tokio::test]
async fn ensure_replaces_a_worker_whose_image_disappeared() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, false, "old-image");
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    wait_for_pull(&supervisor, IMAGE, |state| {
        matches!(state, ImagePull::Ready)
    })
    .await;
    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, "container-1");
    assert_eq!(fake.calls_matching("/images/create").len(), 1);
}

#[tokio::test]
async fn an_image_inspect_that_fails_for_another_reason_is_not_drift() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, false, "image-sha");
    fake.state.lock().unwrap().image_error = Some(500);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
    assert!(fake.calls_matching("/containers/create").is_empty());
}

#[tokio::test]
async fn an_unreadable_local_image_inspect_answers_a_readable_failure() {
    let fake = Fake::new();
    fake.state.lock().unwrap().image_error = Some(500);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(matches!(error, Error::Docker(_)), "{error:?}");
    assert_eq!(error.status(), axum::http::StatusCode::BAD_GATEWAY);
    assert!(
        fake.calls_matching("/images/create").is_empty(),
        "an unreadable image is not pulled as if it were missing"
    );
    assert!(fake.calls_matching("/containers/create").is_empty());
}

#[tokio::test]
async fn a_hung_image_pull_is_aborted_by_shutdown() {
    let fake = Fake::new();
    let gate = fake.gate_pull();
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(matches!(
        ensure(&supervisor, COMPUTER).await.unwrap_err(),
        Error::ImagePulling
    ));
    gate.reached.notified().await;

    tokio::time::timeout(Duration::from_secs(1), supervisor.shutdown())
        .await
        .expect("shutdown aborts a pull hung on the Docker stream");

    assert!(fake.state.lock().unwrap().pull_aborted);
    assert!(supervisor.image_pull_tasks.lock().unwrap().is_empty());
    assert!(supervisor.image_pulls.lock().await.is_empty());
}

#[tokio::test]
async fn ensure_keeps_a_running_worker_even_when_it_drifted() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, "new-image");
    fake.seed_worker(COMPUTER, true, "old-image");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
    assert!(fake.calls_matching("/containers/create").is_empty());
}

#[tokio::test]
async fn ensure_keeps_a_running_worker_whose_space_origin_changed() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, "image-sha");
    let mut running = worker_info(COMPUTER, None, true, "image-sha");
    running["Config"]["Env"][0] = json!("NEHA_WORKER_SPACE_URL=http://old:40000");
    fake.push_container(running);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let container = ensure(&supervisor, COMPUTER).await.unwrap();
    assert_eq!(container, format!("seeded-{}", container_name(COMPUTER)));
    assert!(fake.calls_matching("/containers/create").is_empty());
}

#[tokio::test]
async fn a_container_with_another_computers_labels_is_not_reused() {
    let fake = Fake::new();
    let supervisor = supervisor(Arc::clone(&fake), true);
    // Move the container under the requested name but keep the other label.
    let mut info = worker_info(OTHER, None, false, "old-image");
    info["Name"] = json!(format!("/{}", container_name(COMPUTER)));
    fake.state.lock().unwrap().containers = vec![info];
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(matches!(&error, Error::BadRequest(message) if message.contains("another Computer")));
}

#[tokio::test]
async fn ensure_refuses_a_same_named_volume_another_caller_created_first() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, "new-image");
    fake.state.lock().unwrap().volume_create_response = Some(json!({
        "Name": format!("neha-local-ws-{COMPUTER}"),
        "Labels": {
            "neha.worker": "1",
            "neha.computer": OTHER,
            LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
        },
    }));
    let supervisor = supervisor(Arc::clone(&fake), true);
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(
        matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
        "{error:?}"
    );
    let state = fake.state.lock().unwrap();
    assert!(
        state.containers.is_empty(),
        "no Worker mounts the foreign volume"
    );
    assert!(
        state.volumes.is_empty(),
        "the foreign volume is left untouched"
    );
}

#[tokio::test]
async fn ensure_refuses_a_same_named_volume_it_does_not_own() {
    for foreign in [
        json!({}),
        json!({
            "neha.worker": "1",
            "neha.computer": OTHER,
            LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
        }),
        // The same Computer and marker, but a hosted Space's Workspace:
        // a Local Space's Computer must not adopt it.
        json!({
            "neha.worker": "1",
            "neha.computer": COMPUTER,
            "neha.space_id": OTHER,
            LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
        }),
    ] {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "new-image");
        // A stopped Worker with drift would otherwise be replaced, so the
        // refusal must also leave it in place.
        fake.seed_worker(COMPUTER, false, "old-image");
        fake.seed_volume_labels(&format!("neha-local-ws-{COMPUTER}"), foreign);
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
            "{error:?}"
        );
        assert_eq!(error.status(), axum::http::StatusCode::CONFLICT);
        {
            let state = fake.state.lock().unwrap();
            assert_eq!(state.containers.len(), 1, "the stopped Worker survives");
            assert!(
                state
                    .volumes
                    .contains_key(&format!("neha-local-ws-{COMPUTER}"))
            );
        }
        assert!(fake.calls_matching("/volumes/create").is_empty());
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(
            fake.calls_matching("/volumes/")
                .iter()
                .all(|call| !call.path.contains("force=1")),
            "a foreign volume is never deleted"
        );
        assert!(
            fake.calls_matching("/containers/")
                .iter()
                .all(|call| !call.path.contains("force=1")),
            "the stopped Worker is removed only after its own volume is confirmed"
        );
    }
}

#[tokio::test]
async fn delete_removes_the_container_and_the_workspace() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
    assert!(
        fake.calls_matching("/containers/")
            .iter()
            .any(|call| call.path.contains("force=1"))
    );
    assert!(
        fake.calls_matching("/volumes/")
            .iter()
            .any(|call| call.path.contains("force=1"))
    );
    assert!(
        !fake
            .state
            .lock()
            .unwrap()
            .volumes
            .contains_key(&format!("neha-local-ws-{COMPUTER}"))
    );
    assert!(!supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
}

#[tokio::test]
async fn delete_keeps_a_same_named_volume_it_does_not_own() {
    let fake = Fake::new();
    let volume = format!("neha-local-ws-{COMPUTER}");
    fake.seed_volume(&volume);
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(!supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
    assert!(
        fake.state.lock().unwrap().volumes.contains_key(&volume),
        "another deployment's or a hand-made volume survives the delete"
    );
    assert!(
        fake.calls_matching("/volumes/")
            .iter()
            .all(|call| !call.path.contains("force=1")),
        "no DELETE is sent for a volume this Supervisor does not own"
    );
}

#[tokio::test]
async fn reset_refuses_a_running_worker() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, true, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let error = supervisor
        .reset_worker(COMPUTER, None, 0)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Conflict(message) if message.contains("stop the Worker")));
}

#[tokio::test]
async fn reset_clears_the_workspace_and_reads_the_helper_status_before_removing_it() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
    assert_eq!(generation, 1);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 1)
    );
    let create = fake
        .calls_matching("/containers/create?name=neha-worker-reset-")
        .pop()
        .unwrap();
    let body = create.body.unwrap();
    assert_eq!(body["Entrypoint"], json!(["/bin/sh", "-c"]));
    assert_eq!(body["HostConfig"]["Mounts"][0]["Target"], "/workspace");
    assert_eq!(
        body["HostConfig"]["Mounts"][0]["Source"],
        format!("neha-local-ws-{COMPUTER}")
    );
    // The Supervisor removes the helper after reading its exit status. An
    // AutoRemove helper could disappear during the wait, which would
    // report a cleared Workspace as a failed reset.
    assert!(body["HostConfig"].get("AutoRemove").is_none());
    let calls = fake.calls();
    let waited = calls
        .iter()
        .position(|call| call.path.ends_with("/wait"))
        .unwrap();
    let removed = calls
        .iter()
        .position(|call| call.path.contains("/containers/") && call.path.contains("force=1"))
        .unwrap();
    assert!(
        waited < removed,
        "the exit status is read before the helper is removed"
    );

    let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
    assert_eq!(generation, 2);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 2)
    );
}

#[tokio::test]
async fn reset_with_binary_injection_runs_the_trusted_cleanup_helper() {
    use crate::worker_bin::{WORKER_BIN_CLEANUP_ARG, WORKER_BIN_IMAGE_BINARY};

    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let worker_bin = WorkerBin {
        image: format!("sha256:{}", "1".repeat(64)),
        volume: format!("neha-worker-bin-{}", "1".repeat(64)),
    };
    let supervisor = supervisor_with_settings(
        Arc::clone(&fake),
        true,
        Some(worker_bin.clone()),
        WorkerImageAllowlist::default(),
        None,
        None,
    );
    assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 1);
    let create = fake
        .calls_matching("/containers/create?name=neha-worker-reset-")
        .pop()
        .unwrap();
    let body = create.body.unwrap();
    assert_eq!(body["Image"], worker_bin.image);
    assert_eq!(body["Entrypoint"], json!([WORKER_BIN_IMAGE_BINARY]));
    assert_eq!(body["Cmd"], json!([WORKER_BIN_CLEANUP_ARG]));
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 1)
    );
}

#[tokio::test]
async fn reset_creates_an_owned_volume_when_the_workers_volume_is_missing() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
    let labels = {
        let state = fake.state.lock().unwrap();
        state
            .volumes
            .get(&format!("neha-local-ws-{COMPUTER}"))
            .cloned()
            .expect("the reset leaves an owned Workspace volume")
    };
    assert_eq!(labels[LOCAL_OWNER_LABEL], LOCAL_OWNER_VALUE);
    assert_eq!(labels["neha.computer"], COMPUTER);
    assert!(
        fake.calls_matching("/containers/create?name=neha-worker-reset-")
            .is_empty(),
        "a mount would make Docker recreate the volume without labels"
    );
}

#[tokio::test]
async fn reset_without_a_worker_recreates_an_empty_volume_without_an_image() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
    assert_eq!(generation, 1);
    assert!(fake.calls_matching("/containers/create").is_empty());
    assert!(
        fake.calls_matching(&format!("/volumes/neha-local-ws-{COMPUTER}"))
            .iter()
            .any(|call| call.path.contains("force=1"))
    );
    assert!(
        fake.state
            .lock()
            .unwrap()
            .volumes
            .contains_key(&format!("neha-local-ws-{COMPUTER}"))
    );
}

#[tokio::test]
async fn reset_without_a_worker_or_volume_provisions_nothing() {
    let fake = Fake::new();
    let supervisor = supervisor(Arc::clone(&fake), true);
    let generation = supervisor.reset_worker(COMPUTER, None, 0).await.unwrap();
    assert_eq!(generation, 1);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 1),
        "a reset of a never-provisioned Computer completes without side effects"
    );
    assert!(
        fake.calls_matching("/volumes/create").is_empty(),
        "a reset must not create a Workspace volume for an absent Worker"
    );
    assert!(
        !fake
            .state
            .lock()
            .unwrap()
            .volumes
            .contains_key(&format!("neha-local-ws-{COMPUTER}")),
        "no Workspace volume exists after the reset"
    );
    assert!(
        fake.calls()
            .iter()
            .all(|call| call.method == DockerMethod::Get),
        "a no-op reset only reads from the engine"
    );
}

#[tokio::test]
async fn reset_of_an_absent_worker_records_an_engine_failure_and_recovers() {
    let fake = Fake::new();
    let supervisor = supervisor(Arc::clone(&fake), true);
    // The volume query fails after the reset generation was recorded.
    fake.fail_next_volume_inspect(500);
    let error = supervisor
        .reset_worker(COMPUTER, None, 0)
        .await
        .unwrap_err();
    assert!(matches!(&error, Error::Docker(_)), "{error:?}");
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Failed, 1),
        "an engine failure ends the generation instead of leaving it running"
    );
    assert!(
        fake.calls_matching("/volumes/create").is_empty(),
        "a failed reset must not create a Workspace volume"
    );
    // A retry reads the engine again and completes the empty-machine reset.
    assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 2)
    );
    assert!(
        fake.calls_matching("/volumes/create").is_empty(),
        "the retry still has nothing to create"
    );
}

#[tokio::test]
async fn reset_keeps_a_same_named_volume_it_does_not_own() {
    let fake = Fake::new();
    let volume = format!("neha-local-ws-{COMPUTER}");
    fake.seed_volume(&volume);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let error = supervisor
        .reset_worker(COMPUTER, None, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
        "{error:?}"
    );
    assert_eq!(error.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Failed, 1),
        "a reset that did not clear the Workspace does not report success"
    );
    assert!(
        fake.state.lock().unwrap().volumes.contains_key(&volume),
        "a foreign volume is never removed"
    );
    assert!(fake.calls_matching("/volumes/create").is_empty());
    assert!(
        fake.calls_matching("/volumes/")
            .iter()
            .all(|call| !call.path.contains("force=1"))
    );
}

#[tokio::test]
async fn reset_never_mounts_a_same_named_volume_it_does_not_own() {
    let fake = Fake::new();
    let volume = format!("neha-local-ws-{COMPUTER}");
    fake.seed_worker(COMPUTER, false, "image-sha");
    fake.seed_volume(&volume);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let error = supervisor
        .reset_worker(COMPUTER, None, 0)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::Conflict(message) if message.contains("was not created by this Supervisor")),
        "{error:?}"
    );
    assert!(
        fake.calls_matching("/containers/create?name=neha-worker-reset-")
            .is_empty(),
        "the clearing helper is never created for a foreign volume"
    );
    assert!(fake.state.lock().unwrap().volumes.contains_key(&volume));
}

#[tokio::test]
async fn a_failed_reset_blocks_start_but_not_stop() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    fake.state.lock().unwrap().helper_status = 1;
    let supervisor = supervisor(Arc::clone(&fake), true);
    let error = supervisor
        .reset_worker(COMPUTER, None, 0)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Docker(message) if message.contains("status 1")));
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Failed, 1)
    );
    let error = supervisor
        .start_worker(COMPUTER, None, 0)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Conflict(message) if message.contains("reset")));
    supervisor.stop_worker(COMPUTER, None, 0).await.unwrap();
}

#[tokio::test]
async fn a_dropped_reset_request_still_converges_and_leaves_no_helper_for_delete() {
    use axum::body::Body as HttpBody;
    use axum::http::{Method, Request as HttpRequest, header};
    use tower::ServiceExt as _;

    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let gate = fake.gate_create();
    let app = crate::http::router(Arc::new(crate::http::AppState::new(
        Arc::clone(&supervisor),
        "supervisor-secret",
    )));
    let request = HttpRequest::builder()
        .method(Method::POST)
        .uri(format!("/v1/workers/{COMPUTER}/reset"))
        .header(header::AUTHORIZATION, "Bearer supervisor-secret")
        .header(neha::cluster::EPOCH_HEADER, "0")
        .body(HttpBody::empty())
        .unwrap();
    let pending = tokio::spawn(app.oneshot(request));
    gate.reached.notified().await;
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Running, 1)
    );
    // The client goes away while the clear waits on Docker. Dropping the
    // handler future must detach the reset task, not abort it.
    pending.abort();
    let _ = pending.await;
    gate.release.notify_one();
    for _ in 0..10_000 {
        if supervisor.reset_status(COMPUTER, None).unwrap() == (ResetState::Complete, 1) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 1),
        "the detached reset must converge after the request is gone"
    );
    assert!(
        fake.state
            .lock()
            .unwrap()
            .containers
            .iter()
            .all(|info| !info
                .get("Name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.starts_with("/neha-worker-reset-"))),
        "no reset helper may remain"
    );
    // The fake engine answers 409 while any container still mounts the
    // volume, so this delete also proves the helper was removed first.
    assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
    assert!(
        !fake
            .state
            .lock()
            .unwrap()
            .volumes
            .contains_key(&format!("neha-local-ws-{COMPUTER}"))
    );
}

#[tokio::test]
async fn an_overlong_reset_answers_accepted_without_cancelling_the_clear() {
    use axum::body::Body as HttpBody;
    use axum::http::{Method, Request as HttpRequest, header};
    use tower::ServiceExt as _;

    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let gate = fake.gate_create();
    let app = crate::http::router(Arc::new(
        crate::http::AppState::new(Arc::clone(&supervisor), "supervisor-secret")
            .with_reset_wait_timeout(Duration::from_millis(200)),
    ));
    let request = HttpRequest::builder()
        .method(Method::POST)
        .uri(format!("/v1/workers/{COMPUTER}/reset"))
        .header(header::AUTHORIZATION, "Bearer supervisor-secret")
        .header(neha::cluster::EPOCH_HEADER, "0")
        .body(HttpBody::empty())
        .unwrap();
    let response = tokio::spawn(async move { app.oneshot(request).await })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
    assert_eq!(
        serde_json::from_slice::<Value>(
            &axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap()
        )
        .unwrap(),
        json!({"generation": 1})
    );
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Running, 1),
        "the clear is still running after the bounded wait"
    );
    gate.release.notify_one();
    for _ in 0..10_000 {
        if supervisor.reset_status(COMPUTER, None).unwrap() == (ResetState::Complete, 1) {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 1)
    );
}

#[tokio::test]
async fn an_aborted_reset_task_records_failed_and_releases_the_worker() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let gate = fake.gate_create();
    let started = supervisor
        .start_reset_worker(COMPUTER, None, 0)
        .await
        .unwrap();
    assert_eq!(started.generation, 1);
    gate.reached.notified().await;
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Running, 1)
    );
    started.completion.abort();
    assert!(started.completion.await.unwrap_err().is_cancelled());
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Failed, 1),
        "an aborted reset task must not leave the generation running"
    );
    assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_aborted_reset_settles_before_releasing_the_operation_lock() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let gate = fake.gate_create();
    let started = supervisor
        .start_reset_worker(COMPUTER, None, 0)
        .await
        .unwrap();
    gate.reached.notified().await;
    let finish = supervisor.arm_finish_gate();
    started.completion.abort();
    tokio::task::spawn_blocking(move || finish.entered.recv().unwrap())
        .await
        .unwrap();
    assert!(
        matches!(
            supervisor.locks.computer(None, COMPUTER),
            Err(Error::Conflict(_))
        ),
        "the reset generation must settle before the Computer lock is released"
    );
    finish.release.send(()).unwrap();
    assert!(started.completion.await.unwrap_err().is_cancelled());
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Failed, 1)
    );
    assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
}

#[tokio::test(flavor = "current_thread")]
async fn a_reset_aborted_before_its_first_poll_records_failed_and_can_be_retried() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    let started = supervisor
        .start_reset_worker(COMPUTER, None, 0)
        .await
        .unwrap();
    assert_eq!(started.generation, 1);
    assert!(
        fake.calls_matching("/volumes/").is_empty(),
        "the spawned task has not been polled yet"
    );
    // Abort without yielding first: the task future never runs its body,
    // so only a guard already owning the operation lock before spawn can
    // settle the generation before releasing the lock.
    let finish = supervisor.arm_finish_gate();
    let lock_check = {
        let supervisor = Arc::clone(&supervisor);
        std::thread::spawn(move || {
            finish.entered.recv().unwrap();
            assert!(
                matches!(
                    supervisor.locks.computer(None, COMPUTER),
                    Err(Error::Conflict(_))
                ),
                "a pre-first-poll abort must keep the Computer lock held until the generation settles"
            );
            finish.release.send(()).unwrap();
        })
    };
    started.completion.abort();
    assert!(started.completion.await.unwrap_err().is_cancelled());
    lock_check.join().unwrap();
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Failed, 1),
        "an abort before the first poll must still settle the generation"
    );
    assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 2)
    );
}

#[tokio::test]
async fn a_panicking_reset_task_records_failed_and_a_retry_completes() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    fake.panic_on_next_reset_helper();
    let error = supervisor
        .reset_worker(COMPUTER, None, 0)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Internal(_)), "{error:?}");
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Failed, 1),
        "a panicking reset task must not leave the generation running"
    );
    fake.state.lock().unwrap().panic_on_reset_helper = false;
    assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 2)
    );
}

#[tokio::test]
async fn delete_removes_only_this_computers_orphan_reset_helpers_before_the_volume() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_worker(COMPUTER, false, "image-sha");
    fake.seed_reset_helper(None, COMPUTER);
    fake.seed_reset_helper(None, OTHER);
    fake.seed_reset_helper(Some(SPACE), COMPUTER);
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
    {
        let state = fake.state.lock().unwrap();
        let helpers: Vec<&Value> = state
            .containers
            .iter()
            .filter(|info| info.pointer("/Config/Labels/neha.reset").is_some())
            .collect();
        assert_eq!(
            helpers.len(),
            2,
            "only this Computer's unscoped helper goes"
        );
        assert!(
            helpers.iter().any(|info| {
                info.pointer("/Config/Labels/neha.computer_id") == Some(&json!(OTHER))
            }),
            "another Computer's helper survives"
        );
        assert!(
            helpers.iter().any(|info| {
                info.pointer("/Config/Labels/neha.computer_id") == Some(&json!(COMPUTER))
                    && info.pointer("/Config/Labels/neha.space_id") == Some(&json!(SPACE))
            }),
            "a hosted Space's helper for this Computer survives"
        );
        assert!(
            !state
                .volumes
                .contains_key(&format!("neha-local-ws-{COMPUTER}"))
        );
    }
    let calls = fake.calls();
    let helper_delete = calls
        .iter()
        .position(|call| {
            call.method == DockerMethod::Delete
                && call.path.starts_with("/containers/reset-helper-")
        })
        .expect("the orphan helper is deleted");
    let volume_delete = calls
        .iter()
        .position(|call| call.method == DockerMethod::Delete && call.path.starts_with("/volumes/"))
        .expect("the volume is deleted");
    assert!(helper_delete < volume_delete);
}

#[tokio::test]
async fn delete_space_workers_removes_only_that_spaces_orphan_reset_helpers() {
    let fake = Fake::new();
    fake.seed_space_volume(SPACE, COMPUTER);
    fake.seed_space_volume(OTHER, COMPUTER);
    fake.seed_reset_helper(Some(SPACE), COMPUTER);
    fake.seed_reset_helper(Some(OTHER), COMPUTER);
    let supervisor = supervisor(Arc::clone(&fake), true);
    supervisor
        .delete_space_workers(SPACE, false, 0)
        .await
        .unwrap();
    let state = fake.state.lock().unwrap();
    assert_eq!(state.containers.len(), 1);
    assert_eq!(
        state.containers[0].pointer("/Config/Labels/neha.space_id"),
        Some(&json!(OTHER))
    );
    assert_eq!(state.volumes.len(), 1);
    assert!(
        state
            .volumes
            .contains_key(&format!("neha-local-ws-{OTHER}-{COMPUTER}"))
    );
}

#[tokio::test]
async fn reset_recreates_a_volume_after_removing_an_orphan_reset_helper() {
    let fake = Fake::new();
    fake.seed_owned_volume(COMPUTER);
    fake.seed_reset_helper(None, COMPUTER);
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert_eq!(supervisor.reset_worker(COMPUTER, None, 0).await.unwrap(), 1);
    assert_eq!(
        supervisor.reset_status(COMPUTER, None).unwrap(),
        (ResetState::Complete, 1)
    );
    let state = fake.state.lock().unwrap();
    assert!(
        state.containers.is_empty(),
        "reset removed the orphan helper before recreating the volume"
    );
    assert!(
        state
            .volumes
            .contains_key(&format!("neha-local-ws-{COMPUTER}"))
    );
}

#[tokio::test]
async fn start_and_stop_address_the_existing_worker() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    supervisor.start_worker(COMPUTER, None, 0).await.unwrap();
    supervisor.stop_worker(COMPUTER, None, 0).await.unwrap();
    let starts = fake.calls_matching("/start");
    let stops = fake.calls_matching("/stop");
    assert_eq!(starts.len(), 1);
    assert_eq!(stops.len(), 1);
    // The stop timeout keeps Docker's graceful window inside the Space's
    // 10s HTTP budget; a start has no window to shorten and must stay
    // unparameterized.
    let name = container_name(COMPUTER);
    assert_eq!(starts[0].path, format!("/containers/seeded-{name}/start"));
    assert_eq!(stops[0].path, format!("/containers/seeded-{name}/stop?t=3"));
    assert!(matches!(
        supervisor.start_worker(OTHER, None, 0).await,
        Err(Error::Docker(message)) if message.contains("no such worker")
    ));
}

#[tokio::test]
async fn active_workers_start_from_the_docker_scan_and_respect_mode_ownership() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, true, "image-sha");
    fake.seed_worker_in_state(OTHER, "created");
    fake.seed_worker_in_state(FOREIGN, "restarting");
    fake.seed_worker_in_state(SPACE, "exited");
    // A containerized deployment's Worker on the same engine carries no
    // local ownership marker.
    fake.seed_compose_worker(SPACE, true);

    let local = supervisor(Arc::clone(&fake), true);
    local.sync_active_workers().await;
    // A second reconcile must not add a queued-or-cancelled `created`
    // container back: only running and restarting Workers hold a slot.
    local.sync_active_workers().await;
    let snapshot = local.capacity_snapshot();
    assert_eq!(
        snapshot.active, 2,
        "running and restarting Local Workers occupy slots; a created container does not"
    );
    assert_eq!(snapshot.limit, None);
    assert_eq!(snapshot.queued, 0);
    assert_eq!(snapshot.pressure, CapacityPressure::Normal);
    {
        let active = local.lock_active_workers();
        assert_eq!(active.len(), 2);
        assert!(active.contains(&WorkerKey::new(None, COMPUTER)));
        assert!(active.contains(&WorkerKey::new(None, FOREIGN)));
        assert!(!active.contains(&WorkerKey::new(None, OTHER)));
    }

    let standalone = standalone_supervisor(Arc::clone(&fake), None, None);
    standalone.sync_active_workers().await;
    let active = standalone.lock_active_workers();
    assert_eq!(
        active.len(),
        1,
        "Standalone counts only containers without the Local marker"
    );
    assert!(active.contains(&WorkerKey::new(None, SPACE)));
}

#[tokio::test]
async fn a_failed_reconcile_keeps_the_active_worker_set() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, true, "image-sha");
    let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), None);
    supervisor.sync_active_workers().await;
    assert_eq!(supervisor.observed_active(), 1);

    fake.fail_container_list(500);
    supervisor.sync_active_workers().await;
    assert_eq!(
        supervisor.observed_active(),
        1,
        "a transient Docker listing failure must not under-count active Workers"
    );
    assert_eq!(supervisor.capacity_snapshot().active, 1);
}

#[tokio::test]
async fn a_reconcile_does_not_overwrite_a_worker_started_while_docker_was_listed() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, true, "image-sha");
    fake.seed_worker(OTHER, false, "image-sha");
    let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(2), Some(4));
    supervisor.sync_active_workers().await;
    assert_eq!(supervisor.observed_active(), 1);

    let gate = fake.gate_container_list();
    let syncing = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.sync_active_workers().await })
    };
    gate.reached.notified().await;
    // The list snapshot only knew COMPUTER; a start completes before the
    // Supervisor receives that snapshot.
    assert_eq!(
        supervisor.start_worker(OTHER, None, 0).await.unwrap(),
        StartWorkerOutcome::Started
    );
    assert!(
        supervisor
            .lock_active_workers()
            .contains(&WorkerKey::new(None, OTHER))
    );
    gate.release.notify_one();
    syncing.await.unwrap();
    assert!(
        supervisor
            .lock_active_workers()
            .contains(&WorkerKey::new(None, OTHER)),
        "the reconcile must not erase a Worker started during its Docker listing"
    );
    let snapshot = supervisor.capacity_snapshot();
    assert_eq!(
        (snapshot.active, snapshot.queued, snapshot.pressure),
        (2, 0, CapacityPressure::Full)
    );
}

#[tokio::test]
async fn a_stale_active_entry_does_not_make_a_stopped_worker_already_active() {
    for (max_active, expected_started) in [(1, false), (2, true)] {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        fake.seed_worker(OTHER, true, "image-sha");
        let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(max_active), Some(4));
        supervisor.sync_active_workers().await;
        assert_eq!(supervisor.observed_active(), 2);
        // COMPUTER crashes outside the Supervisor; its active entry is
        // stale until a reconcile, but the inspect says it is not running.
        fake.crash_worker(COMPUTER);
        let outcome = supervisor
            .start_worker_with_request(COMPUTER, None, 0, &StartWorkerRequest::default())
            .await
            .unwrap();
        if expected_started {
            assert_eq!(
                outcome,
                StartWorkerOutcome::Started,
                "max_active={max_active}: the stale entry must not over-limit the start"
            );
            assert_eq!(supervisor.observed_active(), 2);
            assert!(
                supervisor
                    .lock_active_workers()
                    .contains(&WorkerKey::new(None, COMPUTER))
            );
        } else {
            assert_eq!(
                outcome,
                StartWorkerOutcome::Queued {
                    retry_after: Duration::from_secs(2),
                    reason: "capacity_limit".to_owned(),
                    pressure: CapacityPressure::Full,
                },
                "max_active={max_active}: a stopped Worker must ask for a slot instead of \
                     being treated as already active"
            );
            assert!(
                fake.calls_matching("/start").is_empty(),
                "the over-limit start must not start a container"
            );
            let active = supervisor.lock_active_workers();
            assert_eq!(active.len(), 1);
            assert!(active.contains(&WorkerKey::new(None, OTHER)));
            assert!(!active.contains(&WorkerKey::new(None, COMPUTER)));
        }
    }
}

#[tokio::test]
async fn the_reconcile_loop_ends_when_shutdown_is_requested() {
    let fake = Fake::new();
    let supervisor = supervisor(Arc::clone(&fake), true);
    let (shutdown, receiver) = watch::channel(false);
    let task = tokio::spawn(
        Arc::clone(&supervisor).reconcile_active_workers(receiver, ACTIVE_RECONCILE_INTERVAL),
    );
    let _ = shutdown.send(true);
    tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("the reconcile task must end with shutdown")
        .unwrap();
}

#[tokio::test]
async fn a_crashed_worker_releases_its_slot_and_promotes_the_next_start() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, true, "image-sha");
    fake.seed_worker(OTHER, false, "image-sha");
    let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), Some(4));
    supervisor.sync_active_workers().await;
    assert_eq!(supervisor.observed_active(), 1);

    assert_eq!(
        supervisor.start_worker(OTHER, None, 0).await.unwrap(),
        StartWorkerOutcome::Queued {
            retry_after: Duration::from_secs(2),
            reason: "capacity_limit".to_owned(),
            pressure: CapacityPressure::Full,
        }
    );
    let snapshot = supervisor.capacity_snapshot();
    assert_eq!(
        (snapshot.active, snapshot.limit, snapshot.queued),
        (1, Some(1), 1)
    );
    assert_eq!(snapshot.pressure, CapacityPressure::Full);
    assert!(
        fake.calls_matching("/start").is_empty(),
        "a queued start must not ask Docker to start anything"
    );

    // The active Worker crashes outside the Supervisor; the next
    // reconcile frees its slot and promotes the queued Worker into a
    // reservation its Space's next poll claims.
    fake.crash_worker(COMPUTER);
    supervisor.sync_active_workers().await;
    let snapshot = supervisor.capacity_snapshot();
    assert_eq!(
        (snapshot.active, snapshot.queued, snapshot.pressure),
        (0, 0, CapacityPressure::Full),
        "the crashed Worker released its slot; the promoted reservation still occupies the only slot"
    );
    assert_eq!(
        supervisor.start_worker(OTHER, None, 0).await.unwrap(),
        StartWorkerOutcome::Started
    );
    let snapshot = supervisor.capacity_snapshot();
    assert_eq!((snapshot.active, snapshot.queued), (1, 0));
    assert!(
        supervisor
            .lock_active_workers()
            .contains(&WorkerKey::new(None, OTHER))
    );
}

#[tokio::test]
async fn stopping_or_deleting_a_worker_releases_its_slot_and_promotes() {
    for delete in [false, true] {
        let fake = Fake::new();
        fake.seed_worker(COMPUTER, true, "image-sha");
        fake.seed_worker(OTHER, false, "image-sha");
        let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), Some(4));
        supervisor.sync_active_workers().await;
        assert_eq!(supervisor.observed_active(), 1);
        assert_eq!(
            supervisor.start_worker(OTHER, None, 0).await.unwrap(),
            StartWorkerOutcome::Queued {
                retry_after: Duration::from_secs(2),
                reason: "capacity_limit".to_owned(),
                pressure: CapacityPressure::Full,
            }
        );

        if delete {
            assert!(supervisor.delete_worker(COMPUTER, None, 0).await.unwrap());
        } else {
            supervisor.stop_worker(COMPUTER, None, 0).await.unwrap();
        }
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!(
            (snapshot.active, snapshot.queued),
            (0, 0),
            "delete={delete}: the stopped Worker released its slot and promoted the waiter"
        );
        assert_eq!(
            supervisor.start_worker(OTHER, None, 0).await.unwrap(),
            StartWorkerOutcome::Started,
            "delete={delete}"
        );
        let snapshot = supervisor.capacity_snapshot();
        assert_eq!(
            (snapshot.active, snapshot.queued),
            (1, 0),
            "delete={delete}"
        );
    }
}

#[tokio::test]
async fn deleting_a_space_releases_its_active_and_queued_workers() {
    let fake = Fake::new();
    fake.seed_space_worker(SPACE, COMPUTER, true, "image-sha");
    fake.seed_space_worker(SPACE, OTHER, false, "image-sha");
    let supervisor = supervisor_with_limits(Arc::clone(&fake), true, Some(1), Some(4));
    supervisor.sync_active_workers().await;
    assert_eq!(supervisor.observed_active(), 1);
    assert!(matches!(
        supervisor
            .start_worker_with_request(OTHER, Some(SPACE), 0, &StartWorkerRequest::default())
            .await
            .unwrap(),
        StartWorkerOutcome::Queued { .. }
    ));
    let snapshot = supervisor.capacity_snapshot();
    assert_eq!((snapshot.active, snapshot.queued), (1, 1));

    supervisor
        .delete_space_workers(SPACE, true, 0)
        .await
        .unwrap();
    let snapshot = supervisor.capacity_snapshot();
    assert_eq!(
        (snapshot.active, snapshot.queued),
        (0, 0),
        "the Space cleanup released both the active Worker and the queued request"
    );
    assert!(supervisor.lock_active_workers().is_empty());
}

#[test]
fn client_queue_timestamps_become_clamped_instants() {
    let now = Instant::now() + Duration::from_secs(3600);
    let now_ms = 1_000_000_000_000_u128;
    assert_eq!(queued_since_instant(None, now_ms, now), None);
    assert_eq!(
        queued_since_instant(Some(999_999_994_500), now_ms, now),
        Some(now - Duration::from_millis(5_500))
    );
    assert_eq!(
        queued_since_instant(Some(1_000_000_001_000), now_ms, now),
        Some(now),
        "a future client timestamp is treated as now"
    );
    assert_eq!(
        queued_since_instant(Some(1), now_ms, now),
        Some(now - MAX_QUEUED_SINCE_AGE),
        "an old client timestamp is clamped to the fifteen-minute window"
    );
}

#[tokio::test]
async fn shutdown_stops_only_the_running_workers_this_supervisor_created() {
    let fake = Fake::new();
    fake.seed_worker(COMPUTER, true, "image-sha");
    fake.seed_worker(OTHER, false, "image-sha");
    // A containerized deployment's Worker on the same engine carries
    // `neha.worker=1` and no ownership marker. Stopping it would take down
    // another deployment's Desktop when this Local Space quits.
    fake.seed_compose_worker(FOREIGN, true);
    let supervisor = supervisor(Arc::clone(&fake), true);
    assert_eq!(supervisor.stop_local_workers().await.unwrap(), 1);
    let stops = fake.calls_matching("/stop");
    assert_eq!(stops.len(), 1);
    assert_eq!(
        stops[0].path,
        format!("/containers/seeded-{}/stop?t=3", container_name(COMPUTER))
    );
    let list = fake.calls_matching("/containers/json");
    assert_eq!(list.len(), 1);
    assert!(
        list[0].path.contains("neha.local.supervisor%3D1"),
        "the shutdown lists only this Supervisor's Workers: {}",
        list[0].path
    );
}

#[tokio::test]
async fn batch_delete_removes_only_this_supervisors_workers_and_volumes_of_the_space() {
    let fake = Fake::new();
    for computer in [COMPUTER, OTHER] {
        fake.seed_space_volume(SPACE, computer);
        fake.seed_space_worker(SPACE, computer, true, "image-sha");
    }
    // Another deployment's Space resources on the same engine: deleting
    // this Space must not stop its Worker or remove its volume.
    fake.seed_foreign_space_worker(SPACE, FOREIGN, true);
    fake.seed_foreign_space_volume(SPACE, FOREIGN);
    fake.seed_compose_worker(FOREIGN, true);
    let supervisor = supervisor(Arc::clone(&fake), true);
    supervisor
        .delete_space_workers(SPACE, false, 0)
        .await
        .unwrap();
    {
        let state = fake.state.lock().unwrap();
        assert_eq!(state.containers.len(), 2, "the foreign Workers remain");
        assert!(state.containers.iter().all(|info| {
            info.pointer("/Config/Labels")
                .is_some_and(|labels| labels.get(LOCAL_OWNER_LABEL).is_none())
        }));
        assert_eq!(
            state.volumes.len(),
            1,
            "another deployment's Space-labeled volume is kept"
        );
        assert!(
            state
                .volumes
                .values()
                .all(|labels| labels.get(LOCAL_OWNER_LABEL).is_none())
        );
    }
    assert!(fake.calls_matching("/stop").len() == 2);
    assert_eq!(
        fake.calls_matching("/volumes/").len(),
        2,
        "one delete per owned volume"
    );
}

#[tokio::test]
async fn a_container_without_this_supervisors_marker_is_never_adopted() {
    let fake = Fake::new();
    fake.seed_compose_worker(COMPUTER, false);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
    assert!(
        matches!(&error, Error::BadRequest(message) if message.contains("this Supervisor")),
        "{error:?}"
    );
    assert!(fake.calls_matching("/containers/create").is_empty());
    assert!(fake.calls_matching("/volumes/create").is_empty());
}

#[tokio::test]
async fn batch_delete_can_keep_the_workspaces() {
    let fake = Fake::new();
    fake.seed_space_volume(SPACE, COMPUTER);
    fake.seed_space_worker(SPACE, COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    supervisor
        .delete_space_workers(SPACE, true, 0)
        .await
        .unwrap();
    assert!(fake.calls_matching("/volumes/").is_empty());
    assert!(
        fake.state
            .lock()
            .unwrap()
            .volumes
            .contains_key(&format!("neha-local-ws-{SPACE}-{COMPUTER}"))
    );
}

#[tokio::test]
async fn a_second_batch_delete_without_data_removes_volumes_the_first_kept() {
    let fake = Fake::new();
    fake.seed_space_volume(SPACE, COMPUTER);
    fake.seed_space_worker(SPACE, COMPUTER, false, "image-sha");
    let supervisor = supervisor(Arc::clone(&fake), true);
    supervisor
        .delete_space_workers(SPACE, true, 0)
        .await
        .unwrap();
    assert!(fake.state.lock().unwrap().containers.is_empty());
    assert_eq!(fake.state.lock().unwrap().volumes.len(), 1);
    supervisor
        .delete_space_workers(SPACE, false, 0)
        .await
        .unwrap();
    assert!(fake.state.lock().unwrap().volumes.is_empty());
}

#[tokio::test]
async fn a_volume_left_by_a_failed_create_is_removed_by_a_data_delete() {
    let fake = Fake::new();
    fake.seed_space_volume(SPACE, COMPUTER);
    fake.seed_space_volume(OTHER, COMPUTER);
    let supervisor = supervisor(Arc::clone(&fake), true);
    supervisor
        .delete_space_workers(SPACE, false, 0)
        .await
        .unwrap();
    let volumes = &fake.state.lock().unwrap().volumes;
    assert!(!volumes.contains_key(&format!("neha-local-ws-{SPACE}-{COMPUTER}")));
    assert!(
        volumes.contains_key(&format!("neha-local-ws-{OTHER}-{COMPUTER}")),
        "another Space's Workspace is never removed"
    );
}

#[tokio::test]
async fn a_second_operation_on_one_computer_is_a_conflict() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, PULLED_IMAGE_ID);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let gate = fake.gate_create();
    let first = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { ensure(&supervisor, COMPUTER).await })
    };
    gate.reached.notified().await;
    let second = ensure(&supervisor, COMPUTER).await;
    assert!(matches!(second, Err(Error::Conflict(_))));
    gate.release.notify_one();
    assert!(first.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_space_cleanup_conflicts_with_an_in_flight_worker_operation() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, PULLED_IMAGE_ID);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let gate = fake.gate_create();
    let first = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move {
            let workspace = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
            supervisor
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &workspace,
                        space_id: Some(SPACE),
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
        })
    };
    gate.reached.notified().await;
    let cleanup = supervisor.delete_space_workers(SPACE, true, 0).await;
    assert!(matches!(cleanup, Err(Error::Conflict(_))));
    gate.release.notify_one();
    assert!(first.await.unwrap().is_ok());
}

#[test]
fn registration_must_name_this_bridge_and_a_loopback_space() {
    let fake = Fake::new();
    let supervisor = supervisor(fake, false);
    assert!(matches!(
        supervisor.register_space("http://example.com:8790", "localhost:7337"),
        Err(Error::BadRequest(_))
    ));
    assert!(matches!(
        supervisor.register_space("http://host.docker.internal:8790", "example.com:7337"),
        Err(Error::BadRequest(_))
    ));
    supervisor.register_space(SPACE_URL, HOST).unwrap();
    assert!(supervisor.registration().read().unwrap().is_some());
}

#[tokio::test]
async fn epochs_are_enforced_monotonically_per_space_without_blocking_other_spaces() {
    let fake = Fake::new();
    fake.seed_image(IMAGE, PULLED_IMAGE_ID);
    let supervisor = supervisor(Arc::clone(&fake), true);
    let space_b = "01a22339-d491-72c4-96c4-aa076e308e31";
    let ws_a = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
    let ws_b = format!("spaces/{space_b}/workspaces/{OTHER}");
    let ws_unscoped = workspace(FOREIGN);

    supervisor
        .ensure_worker(
            CreateWorker {
                computer: COMPUTER,
                workspace: &ws_a,
                space_id: Some(SPACE),
                public_host: None,
                token: TOKEN,
                image: None,
            },
            5,
        )
        .await
        .unwrap();
    assert_eq!(supervisor.last_epoch(), 5);

    let calls_before_stale = fake.calls().len();
    for result in [
        supervisor
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws_a,
                    space_id: Some(SPACE),
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                4,
            )
            .await
            .map(|_| ()),
        supervisor
            .start_worker(COMPUTER, Some(SPACE), 4)
            .await
            .map(|_| ()),
        supervisor.stop_worker(COMPUTER, Some(SPACE), 4).await,
        supervisor
            .reset_worker(COMPUTER, Some(SPACE), 4)
            .await
            .map(|_| ()),
        supervisor
            .delete_worker(COMPUTER, Some(SPACE), 4)
            .await
            .map(|_| ()),
        supervisor.delete_space_workers(SPACE, true, 4).await,
    ] {
        assert!(
            matches!(result, Err(Error::Conflict(_))),
            "a stale epoch for Space A must conflict: {result:?}"
        );
    }
    assert_eq!(
        fake.calls().len(),
        calls_before_stale,
        "stale epochs must be rejected before calling Docker"
    );

    // The same epoch continues to succeed on Space A.
    supervisor
        .start_worker(COMPUTER, Some(SPACE), 5)
        .await
        .unwrap();

    // Independent Space B at epoch 1 and unscoped None at epoch 0 both
    // succeed even though Space A is already at epoch 5.
    supervisor
        .ensure_worker(
            CreateWorker {
                computer: OTHER,
                workspace: &ws_b,
                space_id: Some(space_b),
                public_host: None,
                token: TOKEN,
                image: None,
            },
            1,
        )
        .await
        .unwrap();
    supervisor
        .ensure_worker(
            CreateWorker {
                computer: FOREIGN,
                workspace: &ws_unscoped,
                space_id: None,
                public_host: None,
                token: TOKEN,
                image: None,
            },
            0,
        )
        .await
        .unwrap();
    assert_eq!(supervisor.last_epoch(), 5);

    // Space B now rejects epoch 0 against its own high-water mark of 1.
    assert!(matches!(
        supervisor.stop_worker(OTHER, Some(space_b), 0).await,
        Err(Error::Conflict(_))
    ));
}

#[test]
fn top_level_volume_mount_prefers_name_over_host_source_and_tmpfs_is_order_independent() {
    let wanted = vec![crate::worker::Mount {
        kind: "volume".to_owned(),
        source: format!("neha-local-ws-{COMPUTER}"),
        target: "/workspace".to_owned(),
        volume_options: None,
        read_only: None,
    }];
    let inspect = json!({
        "Mounts": [{
            "Type": "volume",
            "Name": format!("neha-local-ws-{COMPUTER}"),
            "Source": format!("/var/lib/docker/volumes/neha-local-ws-{COMPUTER}/_data"),
            "Destination": "/workspace",
        }],
    });
    assert!(same_mounts(&inspect, &wanted));

    let wanted_tmpfs = BTreeMap::from([(
        "/tmp".to_owned(),
        crate::worker::WORKER_TMPFS_OPTIONS.to_owned(),
    )]);
    assert!(same_tmpfs_map(
        Some(&json!({"/tmp": "size=256m,nodev,nosuid,noexec,rw"})),
        &wanted_tmpfs,
    ));
    assert!(!same_tmpfs_map(
        Some(&json!({"/tmp": "rw,noexec,nosuid,size=256m"})),
        &wanted_tmpfs,
    ));
}

#[tokio::test]
async fn released_lifecycle_and_image_locks_are_pruned_and_conflicts_stay_fast() {
    let fake = Fake::new();
    let supervisor = supervisor(Arc::clone(&fake), true);
    let held = supervisor.locks.computer(Some(SPACE), COMPUTER).unwrap();
    assert!(
        matches!(
            supervisor.locks.computer(Some(SPACE), COMPUTER),
            Err(Error::Conflict(_))
        ),
        "a second operation on the held Computer conflicts instead of waiting"
    );
    assert!(
        matches!(
            supervisor.locks.space_exclusive(SPACE),
            Err(Error::Conflict(_))
        ),
        "exclusive Space cleanup conflicts while a Computer holds the shared gate"
    );
    drop(held);

    let _other = supervisor.locks.computer(Some(OTHER), OTHER).unwrap();
    {
        let spaces = supervisor.locks.spaces.lock().unwrap();
        assert_eq!(spaces.len(), 1, "released Space gates are pruned");
        assert!(!spaces.contains_key(SPACE));
    }
    {
        let computers = supervisor.locks.computers.lock().unwrap();
        assert_eq!(computers.len(), 1, "released Computer locks are pruned");
        assert!(!computers.contains_key(&(Some(SPACE.to_owned()), COMPUTER.to_owned())));
    }

    // A released image gate leaves nothing behind; while held, callers
    // share the same gate.
    {
        let gate = supervisor.image_lock("example/one:latest");
        assert!(Arc::ptr_eq(
            &gate,
            &supervisor.image_lock("example/one:latest")
        ));
        assert_eq!(supervisor.image_locks.lock().unwrap().len(), 1);
    }
    let _two = supervisor.image_lock("example/two:latest");
    let locks = supervisor.image_locks.lock().unwrap();
    assert_eq!(locks.len(), 1, "released image gates are pruned");
    assert!(!locks.contains_key("example/one:latest"));
}

#[cfg(unix)]
mod standalone_tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;
    use crate::worker::{
        WORKER_EGRESS_GUARD_ENV, WORKER_GUARD_USER, WORKER_RUN_ARG, WORKER_TMPFS_OPTIONS,
    };
    use crate::worker_bin::{WORKER_BIN_BINARY, WORKER_BIN_MOUNT};

    struct StandaloneFixture {
        fake: Arc<Fake>,
        host_data: TempDir,
        workspaces: TempDir,
        spaces: TempDir,
    }

    impl StandaloneFixture {
        fn new() -> Self {
            Self {
                fake: Fake::new(),
                host_data: TempDir::new().unwrap(),
                workspaces: TempDir::new().unwrap(),
                spaces: TempDir::new().unwrap(),
            }
        }

        fn bind_supervisor(&self, network: &str, public_host: Option<&str>) -> Arc<Supervisor> {
            self.supervisor_with(network, public_host, false)
        }

        fn injected_supervisor(&self, worker_bin: WorkerBin) -> Arc<Supervisor> {
            Arc::new(
                Supervisor::new(
                    Arc::clone(&self.fake) as Arc<dyn Docker>,
                    Settings {
                        mode: RuntimeMode::Standalone,
                        image: IMAGE.to_owned(),
                        worker_bin: Some(worker_bin),
                        image_allowlist: "worker:".parse().unwrap(),
                        pull_missing: false,
                        storage: StorageBackend::HostBind {
                            host_data_dir: self.host_data.path().to_path_buf(),
                            workspaces_dir: self.workspaces.path().to_path_buf(),
                            spaces_dir: self.spaces.path().to_path_buf(),
                        },
                        network: "neha-workers".to_owned(),
                        egress: Some(EgressMode::Auto),
                        extra_hosts: Vec::new(),
                        bridge_port: 0,
                        space_url: Some("http://space:7337".to_owned()),
                        public_host: Some("neha.example.com".to_owned()),
                        resources: Resources::default(),
                        max_active: None,
                        max_queue: None,
                    },
                    Arc::new(RwLock::new(None)),
                )
                .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
            )
        }

        fn seed_legacy_guarded_worker(&self, running: bool) {
            let mut info = worker_info(COMPUTER, None, running, "image-sha");
            info.pointer_mut("/Config/Labels")
                .and_then(Value::as_object_mut)
                .unwrap()
                .remove(LOCAL_OWNER_LABEL);
            info.pointer_mut("/Config/Env")
                .and_then(Value::as_array_mut)
                .unwrap()
                .push(json!(format!("{WORKER_EGRESS_GUARD_ENV}=1")));
            self.fake.push_container(info);
        }

        fn pulling_supervisor(&self) -> Arc<Supervisor> {
            self.supervisor_with("neha-workers", Some("neha.example.com"), true)
        }

        fn supervisor_with(
            &self,
            network: &str,
            public_host: Option<&str>,
            pull_missing: bool,
        ) -> Arc<Supervisor> {
            self.supervisor_with_egress(network, public_host, pull_missing, EgressMode::Auto)
        }

        fn supervisor_with_egress(
            &self,
            network: &str,
            public_host: Option<&str>,
            pull_missing: bool,
            egress: EgressMode,
        ) -> Arc<Supervisor> {
            self.supervisor_with_egress_limits(
                network,
                public_host,
                pull_missing,
                egress,
                None,
                None,
            )
        }

        fn supervisor_with_egress_limits(
            &self,
            network: &str,
            public_host: Option<&str>,
            pull_missing: bool,
            egress: EgressMode,
            max_active: Option<usize>,
            max_queue: Option<usize>,
        ) -> Arc<Supervisor> {
            Arc::new(
                Supervisor::new(
                    Arc::clone(&self.fake) as Arc<dyn Docker>,
                    Settings {
                        mode: RuntimeMode::Standalone,
                        image: IMAGE.to_owned(),
                        worker_bin: None,
                        image_allowlist: "worker:".parse().unwrap(),
                        pull_missing,
                        storage: StorageBackend::HostBind {
                            host_data_dir: self.host_data.path().to_path_buf(),
                            workspaces_dir: self.workspaces.path().to_path_buf(),
                            spaces_dir: self.spaces.path().to_path_buf(),
                        },
                        network: network.to_owned(),
                        egress: Some(egress),
                        extra_hosts: Vec::new(),
                        bridge_port: 0,
                        space_url: Some("http://space:7337".to_owned()),
                        public_host: public_host.map(str::to_owned),
                        resources: Resources::default(),
                        max_active,
                        max_queue,
                    },
                    Arc::new(RwLock::new(None)),
                )
                .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
            )
        }

        fn volume_supervisor(&self) -> Arc<Supervisor> {
            Arc::new(
                Supervisor::new(
                    Arc::clone(&self.fake) as Arc<dyn Docker>,
                    Settings {
                        mode: RuntimeMode::Standalone,
                        image: IMAGE.to_owned(),
                        worker_bin: None,
                        image_allowlist: "worker:".parse().unwrap(),
                        pull_missing: false,
                        storage: StorageBackend::SharedVolumeSubpath {
                            workspaces_volume: Some("neha-workspaces".to_owned()),
                            spaces_volume: Some("neha-spaces".to_owned()),
                            workspaces_dir: self.workspaces.path().to_path_buf(),
                            spaces_dir: self.spaces.path().to_path_buf(),
                        },
                        network: "neha-workers".to_owned(),
                        egress: Some(EgressMode::Auto),
                        extra_hosts: Vec::new(),
                        bridge_port: 0,
                        space_url: Some("http://space:7337".to_owned()),
                        public_host: Some("neha.example.com".to_owned()),
                        resources: Resources::default(),
                        max_active: None,
                        max_queue: None,
                    },
                    Arc::new(RwLock::new(None)),
                )
                .with_egress_guard_timings(Duration::from_millis(20), Duration::from_millis(1)),
            )
        }

        fn bind_worker_info(
            &self,
            computer: &str,
            space_id: Option<&str>,
            running: bool,
            image_id: &str,
        ) -> Value {
            let resources = Resources::default();
            let mut labels = json!({
                "neha.worker": "1",
                "neha.computer": computer,
            });
            if let Some(space_id) = space_id {
                labels["neha.space_id"] = json!(space_id);
            }
            let host_ws = match space_id {
                Some(space_id) => format!(
                    "{}/spaces/{space_id}/workspaces/{computer}:/workspace:rw",
                    self.host_data.path().display()
                ),
                None => format!(
                    "{}/workspaces/{computer}:/workspace:rw",
                    self.host_data.path().display()
                ),
            };
            json!({
                "Id": format!("seeded-{}", container_name(computer)),
                "Name": format!("/{}", container_name(computer)),
                "Image": image_id,
                "Config": {
                    "Image": IMAGE,
                    "User": WORKER_GUARD_USER,
                    "Labels": labels,
                    "Env": [
                        "NEHA_WORKER_SPACE_URL=http://space:7337",
                        "NEHA_WORKER_HOST=neha.example.com",
                        format!("NEHA_WORKER_COMPUTER={computer}"),
                        format!("NEHA_WORKER_TOKEN={TOKEN}"),
                        "NEHA_WORKER_WORKING_DIR=/workspace",
                        "NEHA_WORKER_EGRESS_GUARD=1",
                        "PATH=/usr/bin:/bin",
                    ],
                    "WorkingDir": "/workspace",
                },
                "State": {"Running": running},
                "HostConfig": {
                    "Binds": [host_ws],
                    "ReadonlyRootfs": true,
                    "Tmpfs": {"/tmp": WORKER_TMPFS_OPTIONS},
                    "CapDrop": ["ALL"],
                    "CapAdd": crate::worker::WORKER_GUARD_CAPABILITIES,
                    "SecurityOpt": ["no-new-privileges"],
                    "Memory": resources.memory_bytes,
                    "NanoCpus": resources.nano_cpus,
                    "PidsLimit": resources.pids_limit,
                    "ShmSize": resources.shm_bytes,
                    "NetworkMode": "neha-workers",
                    "ExtraHosts": null,
                    "Init": true,
                    "RestartPolicy": {"Name": "no"},
                },
            })
        }

        fn subpath_worker_info(&self, computer: &str, subpath: &str, image_id: &str) -> Value {
            let mut info = self.bind_worker_info(computer, None, false, image_id);
            let host = info["HostConfig"].as_object_mut().unwrap();
            host.remove("Binds");
            host.insert(
                "Mounts".to_owned(),
                json!([{
                    "Type": "volume",
                    "Source": "neha-workspaces",
                    "Target": "/workspace",
                    "VolumeOptions": {"Subpath": subpath},
                }]),
            );
            info
        }
    }

    #[tokio::test]
    async fn standalone_ensure_creates_workspace_without_registration_or_image_pull() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image("worker:v2", "sha256:v2");
        let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
        let ws = workspace(COMPUTER);
        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: Some("worker:v2"),
                },
                0,
            )
            .await
            .unwrap();
        assert_eq!(id, "container-1");
        assert!(fx.workspaces.path().join(COMPUTER).is_dir());
        assert!(fx.fake.calls_matching("/images/create").is_empty());
        let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
        let body = create.body.unwrap();
        assert_eq!(body["Image"], "worker:v2");
        assert_eq!(body["User"], WORKER_GUARD_USER);
        assert_eq!(
            body["HostConfig"]["CapAdd"],
            json!(crate::worker::WORKER_GUARD_CAPABILITIES)
        );
        assert!(
            body["Env"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1")))
        );
        assert!(body["Labels"].get(LOCAL_OWNER_LABEL).is_none());
        assert_eq!(
            body["HostConfig"]["Binds"],
            json!([format!(
                "{}/workspaces/{COMPUTER}:/workspace:rw",
                fx.host_data.path().display()
            )])
        );
        assert_eq!(body["HostConfig"]["Tmpfs"]["/tmp"], WORKER_TMPFS_OPTIONS);
        assert_eq!(body["HostConfig"]["NetworkMode"], "neha-workers");
    }

    #[tokio::test]
    async fn standalone_auto_injects_the_worker_binary_and_skips_the_guard_image_label() {
        let fx = StandaloneFixture::new();
        let worker_bin = WorkerBin {
            image: format!("sha256:{}", "c".repeat(64)),
            volume: format!("neha-worker-bin-{}", "c".repeat(64)),
        };
        // An image built without the single-image egress-guard label is
        // acceptable when the entry point comes from the trusted volume.
        fx.fake.seed_image_without_guard(IMAGE, "image-sha");
        let sup = fx.injected_supervisor(worker_bin.clone());
        let ws = workspace(COMPUTER);
        let request = CreateWorker {
            computer: COMPUTER,
            workspace: &ws,
            space_id: None,
            public_host: None,
            token: TOKEN,
            image: None,
        };
        let id = sup.ensure_worker(request, 0).await.unwrap();
        assert_eq!(id, "container-1");
        let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
        let body = create.body.unwrap();
        assert_eq!(
            body["Image"], "image-sha",
            "the create names the inspected immutable image id"
        );
        assert_eq!(body["Entrypoint"], json!([WORKER_BIN_BINARY]));
        assert_eq!(body["Cmd"], json!([WORKER_RUN_ARG]));
        assert_eq!(body["Healthcheck"], json!({"Test": ["NONE"]}));
        assert_eq!(body["User"], WORKER_GUARD_USER);
        assert_eq!(
            body["HostConfig"]["CapAdd"],
            json!(crate::worker::WORKER_GUARD_CAPABILITIES)
        );
        assert!(
            body["Env"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1")))
        );
        assert!(
            body["HostConfig"]["Mounts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|mount| {
                    mount["Source"] == worker_bin.volume
                        && mount["Target"] == WORKER_BIN_MOUNT
                        && mount["ReadOnly"] == true
                        && mount["VolumeOptions"]["NoCopy"] == true
                })
        );

        assert_eq!(sup.ensure_worker(request, 0).await.unwrap(), id);
        assert_eq!(
            fx.fake.calls_matching("/containers/create").len(),
            1,
            "a stopped injected Worker with matching configuration is reused"
        );
    }

    #[tokio::test]
    async fn standalone_injection_refuses_image_volumes_or_labels_that_shadow_supervisor_mounts() {
        for (case, expected) in [("volume", "volume"), ("label", "label")] {
            let fx = StandaloneFixture::new();
            if case == "volume" {
                fx.fake
                    .seed_image_volumes(IMAGE, "image-sha", &["/opt/neha/bin/nft"]);
            } else {
                fx.fake.seed_image_labels(
                    IMAGE,
                    "image-sha",
                    json!({"neha.local.supervisor": "1"}),
                );
            }
            let sup = fx.injected_supervisor(WorkerBin {
                image: format!("sha256:{}", "e".repeat(64)),
                volume: format!("neha-worker-bin-{}", "e".repeat(64)),
            });
            let ws = workspace(COMPUTER);
            let error = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(error, Error::Docker(ref message) if message.contains(expected)),
                "{case}: {error:?}"
            );
            assert!(fx.fake.calls_matching("/containers/create").is_empty());
        }
    }

    #[tokio::test]
    async fn standalone_injection_refuses_to_start_legacy_workers_in_either_state() {
        for running in [true, false] {
            let fx = StandaloneFixture::new();
            fx.seed_legacy_guarded_worker(running);
            let sup = fx.injected_supervisor(WorkerBin {
                image: format!("sha256:{}", "3".repeat(64)),
                volume: format!("neha-worker-bin-{}", "3".repeat(64)),
            });
            let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
            assert!(
                matches!(error, Error::Docker(ref message)
                        if message.contains("injected Worker binary")),
                "running={running}: {error:?}"
            );
            assert!(
                fx.fake
                    .calls_matching("/containers/")
                    .iter()
                    .any(|call| call.path.contains("force=1")),
                "running={running}: the legacy Worker is removed"
            );
        }
    }

    #[tokio::test]
    async fn standalone_injection_recreates_a_running_worker_created_without_it() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "image-sha");
        // The guard is already present; only the missing injected entry
        // point forces the running Worker to be replaced.
        fx.seed_legacy_guarded_worker(true);
        let sup = fx.injected_supervisor(WorkerBin {
            image: format!("sha256:{}", "d".repeat(64)),
            volume: format!("neha-worker-bin-{}", "d".repeat(64)),
        });
        let ws = workspace(COMPUTER);
        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();
        assert_eq!(id, "container-1");
        assert!(
            fx.fake
                .calls_matching("/containers/")
                .iter()
                .any(|call| call.path.contains("force=1")),
            "the running uninjected Worker is removed"
        );
        let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
        assert_eq!(
            create.body.unwrap()["Entrypoint"],
            json!([WORKER_BIN_BINARY])
        );
    }

    #[tokio::test]
    async fn standalone_pulls_a_missing_image_in_the_background_and_the_next_create_uses_it() {
        let fx = StandaloneFixture::new();
        let gate = fx.fake.gate_pull();
        let sup = fx.pulling_supervisor();
        let ws = workspace(COMPUTER);
        // A Standalone Compose deployment also calls the Supervisor from
        // the Space's ten-second HTTP client, so a missing Worker image
        // pulls in the background and answers `503 image_pulling` without
        // creating a container or Workspace directory.
        let first = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap_err();
        assert!(matches!(first, Error::ImagePulling), "{first:?}");
        gate.reached.notified().await;
        assert!(fx.fake.calls_matching("/containers/create").is_empty());
        assert!(
            !fx.workspaces.path().join(COMPUTER).exists(),
            "a background pull creates no Workspace directory before the image exists"
        );

        // A second create while the pull runs reuses the same background
        // pull instead of starting a second one.
        let second = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap_err();
        assert!(matches!(second, Error::ImagePulling), "{second:?}");
        assert_eq!(fx.fake.calls_matching("/images/create").len(), 1);

        gate.release.notify_one();
        wait_for_pull(&sup, IMAGE, |state| matches!(state, ImagePull::Ready)).await;

        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();
        assert_eq!(id, "container-1");
        assert_eq!(fx.fake.calls_matching("/images/create").len(), 1);
        let create = fx.fake.calls_matching("/containers/create").pop().unwrap();
        assert_eq!(create.body.unwrap()["Image"], PULLED_IMAGE_ID);
        assert!(fx.workspaces.path().join(COMPUTER).is_dir());
    }

    #[tokio::test]
    async fn standalone_ensure_validates_computer_ownership_before_docker() {
        let fx = StandaloneFixture::new();
        let sup = fx.bind_supervisor("neha-workers", None);
        let wrong_ws = workspace(OTHER);
        let error = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &wrong_ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap_err();
        assert!(matches!(error, Error::BadRequest(_)));
        assert!(fx.fake.calls().is_empty());
    }

    #[tokio::test]
    async fn standalone_ensure_keeps_matching_and_recreates_stopped_on_all_drift_axes() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:current");
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
        let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
        let ws = workspace(COMPUTER);
        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();
        assert_eq!(id, format!("seeded-{}", container_name(COMPUTER)));
        assert!(fx.fake.calls_matching("/containers/create").is_empty());

        // Reordered `/tmp` tmpfs options do not trigger false drift.
        let mut reordered = fx.bind_worker_info(COMPUTER, None, false, "sha256:current");
        reordered["HostConfig"]["Tmpfs"] = json!({"/tmp": "size=256m,nodev,nosuid,noexec,rw"});
        fx.fake.state.lock().unwrap().containers = vec![reordered];
        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();
        assert_eq!(id, format!("seeded-{}", container_name(COMPUTER)));
        assert!(fx.fake.calls_matching("/containers/create").is_empty());

        // Verify every single drift axis triggers replacement of a stopped
        // container while keeping Workspace files intact.
        type DriftMutation = (&'static str, fn(&mut Value));
        let mutations: [DriftMutation; 14] = [
            ("image", |info| info["Image"] = json!("sha256:old")),
            ("token", |info| {
                info["Config"]["Env"][3] = json!("NEHA_WORKER_TOKEN=old-token");
            }),
            ("egress_network", |info| {
                info["HostConfig"]["NetworkMode"] = json!("neha-internal");
            }),
            ("pids_limit", |info| {
                info["HostConfig"]["PidsLimit"] = json!(256);
            }),
            ("binds", |info| {
                info["HostConfig"]["Binds"] = json!(["/wrong/path:/workspace:rw"]);
            }),
            ("user", |info| {
                // The `auto` guard plans root at create time; a Worker
                // created as the image's user is the drift.
                info["Config"]["User"] = json!("10001:10001");
            }),
            ("readonly_rootfs", |info| {
                info["HostConfig"]["ReadonlyRootfs"] = json!(false);
            }),
            ("privileged", |info| {
                info["HostConfig"]["Privileged"] = json!(true);
            }),
            ("cap_add", |info| {
                // The `auto` guard legitimately plans NET_ADMIN; another
                // capability is drift the Supervisor must rebuild for.
                info["HostConfig"]["CapAdd"] = json!(["SYS_ADMIN"]);
            }),
            ("cap_drop", |info| {
                info["HostConfig"]["CapDrop"] = json!([]);
            }),
            ("security_opt", |info| {
                info["HostConfig"]["SecurityOpt"] = json!([]);
            }),
            ("tmpfs_nodev", |info| {
                info["HostConfig"]["Tmpfs"] = json!({"/tmp": "rw,noexec,nosuid,size=256m"});
            }),
            ("init", |info| {
                info["HostConfig"]["Init"] = json!(false);
            }),
            ("restart_policy", |info| {
                info["HostConfig"]["RestartPolicy"] = json!({"Name": "always"});
            }),
        ];

        for (label, mutate) in mutations {
            let fx = StandaloneFixture::new();
            fx.fake.seed_image(IMAGE, "sha256:current");
            let keep_dir = fx.workspaces.path().join(COMPUTER);
            std::fs::create_dir(&keep_dir).unwrap();
            let keep_file = keep_dir.join("keep.txt");
            std::fs::write(&keep_file, "the Bot's work").unwrap();

            let mut info = fx.bind_worker_info(COMPUTER, None, false, "sha256:current");
            mutate(&mut info);
            fx.fake.push_container(info);

            let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
            let id = sup
                .ensure_worker(
                    CreateWorker {
                        computer: COMPUTER,
                        workspace: &ws,
                        space_id: None,
                        public_host: None,
                        token: TOKEN,
                        image: None,
                    },
                    0,
                )
                .await
                .unwrap();
            assert_eq!(id, "container-1", "drift axis {label} must recreate");
            assert_eq!(
                std::fs::read_to_string(&keep_file).unwrap(),
                "the Bot's work",
                "replacement on {label} must preserve Workspace files"
            );
        }

        // VolumeOptions.Subpath drift in SharedVolumeSubpath mode.
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:current");
        fx.fake
            .push_container(fx.subpath_worker_info(COMPUTER, OTHER, "sha256:current"));
        let sup = fx.volume_supervisor();
        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();
        assert_eq!(id, "container-1", "Subpath drift must recreate");
    }

    #[tokio::test]
    async fn standalone_keeps_running_unknown_state_and_uninspectable_image_workers() {
        let ws = workspace(COMPUTER);

        // Running worker with drift is untouched.
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:new");
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:old"));
        let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
        assert_eq!(
            sup.ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap(),
            format!("seeded-{}", container_name(COMPUTER))
        );
        assert!(fx.fake.calls_matching("/containers/create").is_empty());

        // Missing State field errs toward running.
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:new");
        let mut unknown_state = fx.bind_worker_info(COMPUTER, None, false, "sha256:old");
        unknown_state.as_object_mut().unwrap().remove("State");
        fx.fake.push_container(unknown_state);
        let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
        assert_eq!(
            sup.ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap(),
            format!("seeded-{}", container_name(COMPUTER))
        );
        assert!(fx.fake.calls_matching("/containers/create").is_empty());

        // Uninspectable image (404) with resource drift does NOT delete a
        // stopped container when pull_missing is false.
        let fx = StandaloneFixture::new();
        let mut drifted = fx.bind_worker_info(COMPUTER, None, false, "sha256:old");
        drifted["HostConfig"]["PidsLimit"] = json!(256);
        fx.fake.push_container(drifted);
        let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
        assert_eq!(
            sup.ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap(),
            format!("seeded-{}", container_name(COMPUTER))
        );
        assert!(fx.fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn standalone_explicitly_refuses_local_supervisor_containers() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_worker(COMPUTER, false, "sha256:local");
        let sup = fx.bind_supervisor("neha-workers", Some("neha.example.com"));
        let ws = workspace(COMPUTER);

        for result in [
            sup.ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .map(|_| ()),
            sup.start_worker(COMPUTER, None, 0).await.map(|_| ()),
            sup.stop_worker(COMPUTER, None, 0).await,
            sup.reset_worker(COMPUTER, None, 0).await.map(|_| ()),
            sup.delete_worker(COMPUTER, None, 0).await.map(|_| ()),
        ] {
            let error = result.unwrap_err();
            assert!(
                matches!(&error, Error::Conflict(message) if message.contains("local Supervisor")),
                "{error:?}"
            );
        }
        assert!(fx.fake.calls_matching("/containers/create").is_empty());
        assert!(
            fx.fake
                .calls_matching("/containers/")
                .iter()
                .all(|call| !call.path.contains("force=1"))
        );
    }

    #[tokio::test]
    async fn standalone_reset_tracks_running_state_refuses_running_worker_and_blocks_start_on_failure()
     {
        let fx = StandaloneFixture::new();
        let root = fx.workspaces.path().join(COMPUTER);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("file.txt"), "data").unwrap();
        let sup = fx.bind_supervisor("neha-workers", None);

        // Running worker is refused with 409 before bumping generation.
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:current"));
        let error = sup.reset_worker(COMPUTER, None, 0).await.unwrap_err();
        assert!(matches!(error, Error::Conflict(msg) if msg.contains("stop the Worker")));
        assert_eq!(
            sup.reset_status(COMPUTER, None).unwrap(),
            (ResetState::None, 0)
        );
        assert_eq!(
            std::fs::read_to_string(root.join("file.txt")).unwrap(),
            "data"
        );

        // Stop worker and test in-flight running state + 409 contention.
        fx.fake.state.lock().unwrap().containers[0]["State"]["Running"] = json!(false);
        let gate = sup.arm_reset_gate();
        let reset_task = {
            let sup = Arc::clone(&sup);
            tokio::spawn(async move { sup.reset_worker(COMPUTER, None, 0).await })
        };
        gate.reached.notified().await;
        assert_eq!(
            sup.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Running, 1)
        );
        assert!(matches!(
            sup.start_worker(COMPUTER, None, 0).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            sup.delete_worker(COMPUTER, None, 0).await,
            Err(Error::Conflict(_))
        ));
        gate.release.notify_one();
        assert_eq!(reset_task.await.unwrap().unwrap(), 1);
        assert_eq!(
            sup.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1)
        );
        assert!(root.is_dir());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);

        // Second reset advances generation to 2.
        assert_eq!(sup.reset_worker(COMPUTER, None, 0).await.unwrap(), 2);
        assert_eq!(
            sup.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 2)
        );

        // Symlinked workspace causes reset failure (400), records Failed,
        // blocks start (409), while stop remains allowed.
        let outside = TempDir::new().unwrap();
        let sentinel = outside.path().join("sentinel.txt");
        std::fs::write(&sentinel, "outside").unwrap();
        std::fs::remove_dir(&root).unwrap();
        symlink(outside.path(), &root).unwrap();

        let error = sup.reset_worker(COMPUTER, None, 0).await.unwrap_err();
        assert!(matches!(error, Error::BadRequest(_)));
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "outside");
        assert_eq!(
            sup.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 3)
        );
        assert!(matches!(
            sup.start_worker(COMPUTER, None, 0).await,
            Err(Error::Conflict(_))
        ));
        sup.stop_worker(COMPUTER, None, 0).await.unwrap();
    }

    /// An `auto` Worker whose startup guard exits the container never
    /// serves. The Supervisor removes it and reports the failure, so the
    /// Space's retry creates a fresh Worker instead of starting the
    /// unguarded one again.
    #[tokio::test]
    async fn standalone_auto_start_removes_a_worker_whose_guard_failed() {
        let fx = StandaloneFixture::new();
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
        let sup = fx.bind_supervisor("neha-workers", None);
        fx.fake.fail_next_start();

        let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
        assert!(
            matches!(&error, Error::Docker(message) if message.contains("egress guard")),
            "{error:?}"
        );
        assert_eq!(
            fx.fake.calls_matching("/start").len(),
            1,
            "the start is attempted once"
        );
        assert_eq!(
            fx.fake.calls_matching("force=1").len(),
            1,
            "the unguarded container is removed"
        );
        assert!(
            fx.fake.state.lock().unwrap().containers.is_empty(),
            "a failed guard leaves no Worker to retry"
        );
    }

    #[tokio::test]
    async fn standalone_auto_start_keeps_a_worker_that_passed_the_guard() {
        let fx = StandaloneFixture::new();
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
        let sup = fx.bind_supervisor("neha-workers", None);

        sup.start_worker(COMPUTER, None, 0).await.unwrap();
        assert_eq!(
            fx.fake.state.lock().unwrap().containers[0]["State"]["Running"],
            json!(true)
        );
        assert!(
            fx.fake.calls_matching("force=1").is_empty(),
            "a running Worker is left alone"
        );
    }

    /// `open` is the explicit unfiltered mode: it installs no guard and
    /// expects none, so a start is not failed for a container that exits
    /// straight away (that is the operator's unfiltered route).
    #[tokio::test]
    async fn standalone_open_start_expects_no_egress_guard() {
        let fx = StandaloneFixture::new();
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
        let sup = fx.supervisor_with_egress("neha-workers", None, false, EgressMode::Open);
        fx.fake.fail_next_start();

        sup.start_worker(COMPUTER, None, 0).await.unwrap();
        assert!(
            fx.fake.calls_matching("force=1").is_empty(),
            "open mode does not treat an exiting container as a guard failure"
        );
        assert_eq!(fx.fake.state.lock().unwrap().containers.len(), 1);
    }

    /// The guard lives in the Worker image. An image from before it would
    /// ignore the guard request and serve unguarded while the container
    /// holds root and NET_ADMIN, so `auto` refuses an unlabelled image
    /// before creating anything.
    #[tokio::test]
    async fn standalone_auto_refuses_an_image_without_the_guard_label() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
        let sup = fx.bind_supervisor("neha-workers", None);
        let ws = workspace(COMPUTER);

        let error = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Docker(message) if message.contains("same version")),
            "{error:?}"
        );
        assert!(
            fx.fake.calls_matching("/containers/create").is_empty(),
            "an unguarded image must not create a container"
        );
    }

    /// A stopped Worker created from an old image must not be started:
    /// the label check fails the start with a readable `502`.
    #[tokio::test]
    async fn standalone_auto_start_refuses_a_worker_from_an_old_image() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:old"));
        let sup = fx.bind_supervisor("neha-workers", None);

        let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
        assert!(
            matches!(&error, Error::Docker(message) if message.contains("same version")),
            "{error:?}"
        );
        assert!(
            fx.fake.calls_matching("/start").is_empty(),
            "the unguarded Worker must never be started"
        );
        assert_eq!(fx.fake.state.lock().unwrap().containers.len(), 1);
    }

    /// An already-running old Worker is not silently reused by `auto`
    /// either; the Space sees the failed lifecycle instead of work going
    /// to a container that never installed the guard.
    #[tokio::test]
    async fn standalone_auto_ensure_refuses_a_running_worker_from_an_old_image() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:old"));
        let sup = fx.bind_supervisor("neha-workers", None);
        let ws = workspace(COMPUTER);

        let error = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Docker(message) if message.contains("same version")),
            "{error:?}"
        );
    }

    /// Starting a stopped Worker created under `open` is the other way an
    /// unguarded container could be brought back. `auto` removes it before
    /// start and asks the Space to create a guarded replacement.
    #[tokio::test]
    async fn standalone_auto_start_removes_a_stopped_worker_without_the_guard_env() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:current");
        let mut unguarded = fx.bind_worker_info(COMPUTER, None, false, "sha256:current");
        unguarded["Config"]["Env"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| entry.as_str() != Some(&format!("{WORKER_EGRESS_GUARD_ENV}=1")));
        fx.fake.push_container(unguarded);
        let sup = fx.bind_supervisor("neha-workers", None);

        let error = sup.start_worker(COMPUTER, None, 0).await.unwrap_err();
        assert!(
            matches!(&error, Error::Docker(message) if message.contains("without the egress guard")),
            "{error:?}"
        );
        assert!(
            fx.fake.calls_matching("/start").is_empty(),
            "the unguarded Worker is never started"
        );
        assert_eq!(
            fx.fake.calls_matching("force=1").len(),
            1,
            "the stopped unguarded container is removed"
        );
        assert!(
            fx.fake.state.lock().unwrap().containers.is_empty(),
            "the Space's retry starts from a fresh create"
        );
    }

    /// A Worker created under `open` carries no guard variable, so its
    /// entry point never installed the policy. Switching the Supervisor to
    /// `auto` must stop and rebuild it, not reuse it just because its image
    /// now carries the guard label.
    #[tokio::test]
    async fn standalone_auto_recreates_a_running_worker_without_the_guard_env() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:current");
        let mut unguarded = fx.bind_worker_info(COMPUTER, None, true, "sha256:current");
        unguarded["Config"]["Env"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| entry.as_str() != Some(&format!("{WORKER_EGRESS_GUARD_ENV}=1")));
        fx.fake.push_container(unguarded);
        let sup = fx.bind_supervisor("neha-workers", None);
        let ws = workspace(COMPUTER);

        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();

        assert_eq!(id, "container-1", "the unguarded Worker is replaced");
        assert_eq!(
            fx.fake.calls_matching("force=1").len(),
            1,
            "the running unguarded container is removed"
        );
        let create = fx
            .fake
            .calls_matching("/containers/create")
            .pop()
            .expect("a guarded Worker is created");
        assert!(
            create.body.unwrap()["Env"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1"))),
            "the replacement asks its entry point for the guard"
        );
    }

    /// While a Worker is starting behind the egress guard, its container is
    /// already running and its admission slot is still in flight. A
    /// reconcile that lists the running container must not count the same
    /// Worker as both active and in flight.
    #[tokio::test]
    async fn a_starting_worker_is_counted_once_across_reconcile_and_in_flight() {
        const THIRD: &str = "01a22339-d491-72c4-96c4-aa076e308e2b";
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:current");
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:current"));
        fx.fake
            .push_container(fx.bind_worker_info(OTHER, None, false, "sha256:current"));
        fx.fake
            .push_container(fx.bind_worker_info(THIRD, None, false, "sha256:current"));
        let sup = fx.supervisor_with_egress_limits(
            "neha-workers",
            None,
            false,
            EgressMode::Auto,
            Some(3),
            Some(4),
        );
        sup.sync_active_workers().await;
        assert_eq!(sup.observed_active(), 1);

        let inspect_gate = fx.fake.gate_running_inspect();
        let starting = {
            let sup = Arc::clone(&sup);
            tokio::spawn(async move { sup.start_worker(OTHER, None, 0).await })
        };
        // The guard's poll sees OTHER running while the start still holds
        // its in-flight slot.
        inspect_gate.reached.notified().await;
        assert_eq!(sup.lock_admission().in_flight_len(), 1);
        sup.sync_active_workers().await;
        let snapshot = sup.capacity_snapshot();
        assert_eq!(
            snapshot.active, 1,
            "the reconcile counts the starting Worker through its in-flight slot, not the active set"
        );
        assert_eq!(
            snapshot.pressure,
            CapacityPressure::Normal,
            "one active and one in-flight Worker of three slots is not full"
        );

        let third = {
            let sup = Arc::clone(&sup);
            tokio::spawn(async move { sup.start_worker(THIRD, None, 0).await })
        };
        for _ in 0..10_000 {
            if sup.lock_admission().in_flight_len() == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            sup.lock_admission().in_flight_len(),
            2,
            "a third start is admitted because the starting Worker occupies one slot, not two"
        );
        inspect_gate.release.notify_one();
        assert_eq!(
            starting.await.unwrap().unwrap(),
            StartWorkerOutcome::Started
        );
        assert_eq!(third.await.unwrap().unwrap(), StartWorkerOutcome::Started);
        assert_eq!(sup.observed_active(), 3);
    }

    /// Recreating a running unguarded Worker removes its container; the
    /// slot must be released and the queued Worker behind it promoted.
    #[tokio::test]
    async fn recreating_a_running_unguarded_worker_releases_its_slot() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:current");
        let mut unguarded = fx.bind_worker_info(COMPUTER, None, true, "sha256:current");
        unguarded["Config"]["Env"]
            .as_array_mut()
            .unwrap()
            .retain(|entry| entry.as_str() != Some(&format!("{WORKER_EGRESS_GUARD_ENV}=1")));
        fx.fake.push_container(unguarded);
        fx.fake
            .push_container(fx.bind_worker_info(OTHER, None, false, "sha256:current"));
        let sup = fx.supervisor_with_egress_limits(
            "neha-workers",
            None,
            false,
            EgressMode::Auto,
            Some(1),
            Some(4),
        );
        sup.sync_active_workers().await;
        assert_eq!(sup.observed_active(), 1);
        assert_eq!(
            sup.start_worker_with_request(OTHER, None, 0, &StartWorkerRequest::default())
                .await
                .unwrap(),
            StartWorkerOutcome::Queued {
                retry_after: Duration::from_secs(2),
                reason: "capacity_limit".to_owned(),
                pressure: CapacityPressure::Full,
            }
        );
        assert_eq!(sup.capacity_snapshot().queued, 1);

        sup.ensure_worker(
            CreateWorker {
                computer: COMPUTER,
                workspace: &workspace(COMPUTER),
                space_id: None,
                public_host: None,
                token: TOKEN,
                image: None,
            },
            0,
        )
        .await
        .unwrap();

        assert!(
            !sup.lock_active_workers()
                .contains(&WorkerKey::new(None, COMPUTER)),
            "the removed running Worker no longer holds a slot"
        );
        let snapshot = sup.capacity_snapshot();
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.queued, 0, "the queued Worker was promoted");
        assert_eq!(
            snapshot.pressure,
            CapacityPressure::Full,
            "the promoted reservation occupies the only slot"
        );
        assert_eq!(
            sup.start_worker_with_request(OTHER, None, 0, &StartWorkerRequest::default())
                .await
                .unwrap(),
            StartWorkerOutcome::Started,
            "the promoted Worker claims its slot"
        );
        assert_eq!(sup.observed_active(), 1);
    }

    /// The same check must not rebuild a Worker that already carries the
    /// guard variable: every connect would then restart a healthy Worker.
    #[tokio::test]
    async fn standalone_auto_reuses_a_running_worker_with_the_guard_env() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image(IMAGE, "sha256:current");
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, true, "sha256:current"));
        let sup = fx.bind_supervisor("neha-workers", None);
        let ws = workspace(COMPUTER);

        let id = sup
            .ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: None,
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await
            .unwrap();

        assert_eq!(id, format!("seeded-{}", container_name(COMPUTER)));
        assert!(
            fx.fake.calls_matching("/containers/create").is_empty(),
            "a guarded running Worker is reused"
        );
        assert!(fx.fake.calls_matching("force=1").is_empty());
    }

    /// `open` is the explicit unfiltered mode and keeps working with an
    /// image that has no guard label.
    #[tokio::test]
    async fn standalone_open_accepts_an_image_without_the_guard_label() {
        let fx = StandaloneFixture::new();
        fx.fake.seed_image_without_guard(IMAGE, "sha256:old");
        let sup = fx.supervisor_with_egress("neha-workers", None, false, EgressMode::Open);
        let ws = workspace(COMPUTER);

        sup.ensure_worker(
            CreateWorker {
                computer: COMPUTER,
                workspace: &ws,
                space_id: None,
                public_host: None,
                token: TOKEN,
                image: None,
            },
            0,
        )
        .await
        .expect("open mode does not require the guard label");
    }

    #[tokio::test]
    async fn standalone_delete_and_batch_delete_handle_keep_data_and_local_isolation() {
        let fx = StandaloneFixture::new();
        let single_ws = fx.workspaces.path().join(COMPUTER);
        std::fs::create_dir(&single_ws).unwrap();
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, None, false, "sha256:current"));
        let sup = fx.bind_supervisor("neha-workers", None);

        assert!(sup.delete_worker(COMPUTER, None, 0).await.unwrap());
        assert!(!single_ws.exists());
        assert!(!sup.delete_worker(COMPUTER, None, 0).await.unwrap());

        // Batch delete: Standalone Space containers + one Local container
        // sharing the same Space label.
        let space_ws = fx.spaces.path().join(SPACE).join("workspaces");
        std::fs::create_dir_all(space_ws.join(COMPUTER)).unwrap();
        std::fs::write(space_ws.join("sentinel.txt"), "keep me").unwrap();
        fx.fake
            .push_container(fx.bind_worker_info(COMPUTER, Some(SPACE), true, "sha256:current"));
        fx.fake
            .seed_space_worker(SPACE, FOREIGN, true, "sha256:local");

        // Seed failed reset on SPACE and another Space to verify scoping.
        let other_space = "01a22339-d491-72c4-96c4-aa076e308e30";
        sup.begin_reset(COMPUTER, Some(SPACE)).unwrap();
        sup.finish_reset(COMPUTER, Some(SPACE), 1, false).unwrap();
        sup.begin_reset(OTHER, Some(other_space)).unwrap();

        // keep_data = true removes Standalone worker, skips Local worker,
        // preserves workspace files AND preserves failed reset state.
        sup.delete_space_workers(SPACE, true, 0).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(space_ws.join("sentinel.txt")).unwrap(),
            "keep me"
        );
        assert_eq!(
            sup.reset_status(COMPUTER, Some(SPACE)).unwrap(),
            (ResetState::Failed, 1)
        );
        assert!(matches!(
            sup.start_worker(COMPUTER, Some(SPACE), 0).await,
            Err(Error::Conflict(_))
        ));
        {
            let state = fx.fake.state.lock().unwrap();
            assert_eq!(state.containers.len(), 1);
            assert_eq!(
                state.containers[0]["Config"]["Labels"][LOCAL_OWNER_LABEL],
                LOCAL_OWNER_VALUE
            );
        }
        // Verify Docker filter carries ONLY neha.worker=1 & neha.space_id.
        let list_call = fx.fake.calls_matching("/containers/json").pop().unwrap();
        assert!(!list_call.path.contains(LOCAL_OWNER_LABEL));

        // keep_data = false purges workspace and clears ONLY SPACE's reset state.
        sup.delete_space_workers(SPACE, false, 0).await.unwrap();
        assert!(!space_ws.exists());
        assert_eq!(
            sup.reset_status(COMPUTER, Some(SPACE)).unwrap(),
            (ResetState::None, 0)
        );
        assert_eq!(
            sup.reset_status(OTHER, Some(other_space)).unwrap(),
            (ResetState::Running, 1)
        );
    }

    #[tokio::test]
    async fn independent_computers_can_share_the_space_gate_while_cleanup_is_exclusive() {
        let fx = StandaloneFixture::new();
        let sup = fx.bind_supervisor("neha-workers", None);

        // Two different Computers in the same Space acquire locks concurrently.
        let first_lock = sup.locks.computer(Some(SPACE), COMPUTER).unwrap();
        let second_lock = sup.locks.computer(Some(SPACE), OTHER).unwrap();
        // Exclusive Space cleanup conflicts while Computers hold shared locks.
        assert!(matches!(
            sup.delete_space_workers(SPACE, true, 0).await,
            Err(Error::Conflict(_))
        ));
        drop(first_lock);
        drop(second_lock);

        // While cleanup holds exclusive Space lock, ensure conflicts with 409.
        let exclusive = sup.locks.space_exclusive(SPACE).unwrap();
        let ws = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        assert!(matches!(
            sup.ensure_worker(
                CreateWorker {
                    computer: COMPUTER,
                    workspace: &ws,
                    space_id: Some(SPACE),
                    public_host: None,
                    token: TOKEN,
                    image: None,
                },
                0,
            )
            .await,
            Err(Error::Conflict(_))
        ));
        drop(exclusive);
    }

    #[tokio::test]
    async fn standalone_batch_delete_is_idempotent_on_disappearing_workers_and_surfaces_partial_failure()
     {
        struct ScriptedDocker {
            calls: Mutex<Vec<(DockerMethod, String)>>,
            mode: &'static str,
        }
        impl Docker for ScriptedDocker {
            fn call<'a>(
                &'a self,
                request: DockerRequest,
            ) -> BoxFuture<'a, Result<Value, DockerError>> {
                // This script models disappearing Workers, not transfer resources.
                if request.method == DockerMethod::Get && request.path.contains("neha.transfer") {
                    return Box::pin(async move {
                        Ok(if request.path.starts_with("/volumes?") {
                            json!({"Volumes": []})
                        } else {
                            json!([])
                        })
                    });
                }
                let mut calls = self.calls.lock().unwrap();
                calls.push((request.method, request.path.clone()));
                let index = calls.len();
                drop(calls);
                Box::pin(async move {
                    match self.mode {
                        "disappear" => {
                            if request.method == DockerMethod::Get {
                                return Ok(if index == 1 {
                                    json!([{"Id": "gone"}])
                                } else {
                                    json!([])
                                });
                            }
                            Err(DockerError::http(&request, 404, "not found"))
                        }
                        "partial_failure" => {
                            if request.method == DockerMethod::Get {
                                return Ok(json!([{"Id": "one"}, {"Id": "two"}]));
                            }
                            if request.path == "/containers/two/stop?t=3" {
                                return Err(DockerError::http(&request, 500, "daemon error"));
                            }
                            Ok(Value::Null)
                        }
                        _ => unreachable!(),
                    }
                })
            }
            fn stream<'a>(
                &'a self,
                _request: DockerRequest,
            ) -> BoxFuture<'a, Result<(), DockerError>> {
                Box::pin(async { Ok(()) })
            }
        }

        let spaces = TempDir::new().unwrap();
        let workspaces = TempDir::new().unwrap();
        let host_data = TempDir::new().unwrap();
        let make_sup = |mode: &'static str| {
            let docker = Arc::new(ScriptedDocker {
                calls: Mutex::new(Vec::new()),
                mode,
            });
            let sup = Supervisor::new(
                Arc::clone(&docker) as Arc<dyn Docker>,
                Settings {
                    mode: RuntimeMode::Standalone,
                    image: IMAGE.to_owned(),
                    worker_bin: None,
                    image_allowlist: "worker:".parse().unwrap(),
                    pull_missing: false,
                    storage: StorageBackend::HostBind {
                        host_data_dir: host_data.path().to_path_buf(),
                        workspaces_dir: workspaces.path().to_path_buf(),
                        spaces_dir: spaces.path().to_path_buf(),
                    },
                    network: "neha-workers".to_owned(),
                    egress: Some(EgressMode::Auto),
                    extra_hosts: Vec::new(),
                    bridge_port: 0,
                    space_url: Some("http://space:7337".to_owned()),
                    public_host: None,
                    resources: Resources::default(),
                    max_active: None,
                    max_queue: None,
                },
                Arc::new(RwLock::new(None)),
            );
            (sup, docker)
        };

        let (sup, docker) = make_sup("disappear");
        sup.delete_space_workers(SPACE, true, 0).await.unwrap();
        sup.delete_space_workers(SPACE, true, 0).await.unwrap();
        {
            let calls = docker.calls.lock().unwrap();
            assert_eq!(
                calls.iter().map(|(m, _)| *m).collect::<Vec<_>>(),
                vec![
                    DockerMethod::Get,
                    DockerMethod::Post,
                    DockerMethod::Delete,
                    DockerMethod::Get
                ]
            );
            assert_eq!(calls[1].1, "/containers/gone/stop?t=3");
            assert_eq!(calls[2].1, "/containers/gone?force=1");
        }

        let (sup, docker) = make_sup("partial_failure");
        let error = sup.delete_space_workers(SPACE, true, 0).await.unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::BAD_GATEWAY);
        let calls = docker.calls.lock().unwrap();
        assert_eq!(
            calls.iter().map(|(m, _)| *m).collect::<Vec<_>>(),
            vec![
                DockerMethod::Get,
                DockerMethod::Post,
                DockerMethod::Delete,
                DockerMethod::Post,
            ]
        );
    }
}

#[tokio::test]
async fn start_refuses_a_stopped_worker_after_the_image_allowlist_tightens() {
    let fake = Fake::new();
    let custom = "ghcr.io/suraciii/neha-worker:custom";
    let custom_id = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    fake.seed_image(custom, custom_id);
    let permissive = supervisor_with_settings(
        Arc::clone(&fake),
        true,
        None,
        "ghcr.io/suraciii/neha-worker".parse().unwrap(),
        None,
        None,
    );
    ensure_with_image(&permissive, COMPUTER, Some(custom))
        .await
        .unwrap();

    // `pull_missing` resolved `Config.Image` to the `sha256:` ID while
    // `plan_worker` recorded the validated reference in `neha.image`.
    {
        let state = fake.state.lock().unwrap();
        assert_eq!(state.containers[0]["Config"]["Image"], custom_id);
        assert_eq!(
            state.containers[0]["Config"]["Labels"][WORKER_IMAGE_LABEL],
            custom
        );
    }

    let tightened = supervisor_with_settings(
        Arc::clone(&fake),
        true,
        None,
        WorkerImageAllowlist::default(),
        None,
        None,
    );
    let error = tightened.start_worker(COMPUTER, None, 1).await.unwrap_err();
    assert!(
        matches!(error, Error::BadRequest(ref message) if message.contains("not allowed")),
        "{error:?}"
    );
    assert!(
        fake.calls_matching("/start").is_empty(),
        "a disallowed stopped container must never be started"
    );
    assert_eq!(tightened.observed_active(), 0);
}

#[tokio::test]
async fn start_enforces_the_image_allowlist_for_legacy_containers_without_image_label() {
    let fake = Fake::new();
    let default_id = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
    let evil_id = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
    fake.seed_image(IMAGE, default_id);

    // Legacy container with a disallowed tag and no `neha.image` label is refused.
    let mut disallowed_tag = worker_info(COMPUTER, None, false, evil_id);
    disallowed_tag["Config"]["Image"] = json!("evil.example/worker:latest");
    fake.push_container(disallowed_tag);

    // Legacy container created with a resolved `sha256:` ID for a non-default image is refused.
    let mut disallowed_id = worker_info(OTHER, None, false, evil_id);
    disallowed_id["Config"]["Image"] = json!(evil_id);
    fake.push_container(disallowed_id);

    // Legacy default-image container with a tag still starts.
    let default_tag_computer = "01a22339-d491-72c4-96c4-aa076e308e2a";
    fake.push_container(worker_info(default_tag_computer, None, false, default_id));

    // Legacy default-image container with a resolved `sha256:` ID still starts.
    let default_id_computer = "01a22339-d491-72c4-96c4-aa076e308e2b";
    let mut default_resolved = worker_info(default_id_computer, None, false, default_id);
    default_resolved["Config"]["Image"] = json!(default_id);
    fake.push_container(default_resolved);

    let supervisor = supervisor_with_settings(
        Arc::clone(&fake),
        true,
        None,
        WorkerImageAllowlist::default(),
        None,
        None,
    );

    for refused in [COMPUTER, OTHER] {
        let error = supervisor.start_worker(refused, None, 1).await.unwrap_err();
        assert!(
            matches!(error, Error::BadRequest(ref message) if message.contains("not allowed")),
            "{refused}: {error:?}"
        );
    }
    assert!(
        fake.calls_matching("/start").is_empty(),
        "disallowed legacy containers must not reach Docker /start"
    );

    assert_eq!(
        supervisor
            .start_worker(default_tag_computer, None, 1)
            .await
            .unwrap(),
        StartWorkerOutcome::Started
    );
    assert_eq!(
        supervisor
            .start_worker(default_id_computer, None, 1)
            .await
            .unwrap(),
        StartWorkerOutcome::Started
    );
    assert_eq!(fake.calls_matching("/start").len(), 2);
}
