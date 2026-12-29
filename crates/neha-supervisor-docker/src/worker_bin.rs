//! The Worker binary image and the named volume it is installed into.
//!
//! With `NEHA_WORKER_BIN_IMAGE` configured, Workers keep the business image's
//! desktop but run a static Worker binary installed from a small, separately
//! versioned image. Startup installs it from the resolved immutable image id
//! into `neha-worker-bin-<digest>`, then every Worker and transfer mounts that
//! volume read-only at `/opt/neha/bin`.
//!
//! The install is idempotent and always re-runs at startup, so an interrupted
//! install is repaired before anything is served. The volume is checked by its
//! labels first: a same-named volume created by anything else is never mounted.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use serde_json::{Value, json};

use crate::docker::{
    Docker, DockerError, DockerRequest, ImageReference, inspect_image, pull_image,
    remove_container, wait_container,
};
use crate::error::Error;

pub(crate) use neha::worker_bin::{
    CLEANUP as WORKER_BIN_CLEANUP_ARG, IMAGE as WORKER_BIN_IMAGE_BINARY,
    INJECTED as WORKER_BIN_BINARY, INSTALL as WORKER_BIN_INSTALL_ARG, MOUNT as WORKER_BIN_MOUNT,
};

/// The prefix of the named volume that holds one Worker binary image.
pub const WORKER_BIN_VOLUME_PREFIX: &str = "neha-worker-bin-";
/// The marker every binary volume carries.
pub const WORKER_BIN_LABEL: &str = "neha.worker-bin";
/// The immutable image id the volume belongs to.
pub const WORKER_BIN_IMAGE_LABEL: &str = "neha.worker-bin.image";

/// The resolved Worker binary image and the volume it is installed into.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerBin {
    /// The immutable image id the install ran from.
    pub image: String,
    /// The named volume Workers mount at [`WORKER_BIN_MOUNT`].
    pub volume: String,
}

/// The named volume that holds one resolved Worker binary image.
pub fn volume_name(image_id: &str) -> Result<String, Error> {
    let digest = image_id
        .strip_prefix("sha256:")
        .filter(|digest| digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| {
            Error::Docker(format!(
                "the Worker binary image id {image_id:?} is not an immutable sha256 image id"
            ))
        })?;
    Ok(format!("{WORKER_BIN_VOLUME_PREFIX}{digest}"))
}

fn labels(image_id: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (WORKER_BIN_LABEL.to_owned(), "1".to_owned()),
        (WORKER_BIN_IMAGE_LABEL.to_owned(), image_id.to_owned()),
    ])
}

fn owns_volume(info: &Value, volume: &str, image_id: &str) -> bool {
    let labels = info.get("Labels");
    let label = |name: &str| {
        labels
            .and_then(|labels| labels.get(name))
            .and_then(Value::as_str)
    };
    info.get("Name").and_then(Value::as_str) == Some(volume)
        && label(WORKER_BIN_LABEL) == Some("1")
        && label(WORKER_BIN_IMAGE_LABEL) == Some(image_id)
}

/// Whether an image-declared volume would shadow the injected Worker binary
/// mount or the Workspace mount.
///
/// Docker creates an anonymous volume for every `Config.Volumes` path the
/// create request did not mount. A declaration at `/opt/neha/bin`, below it
/// (such as `/opt/neha/bin/nft`), or at an ancestor would hide the trusted
/// binaries the injected entry point runs; the same holds for `/workspace`.
/// Relative paths and `..` segments are refused because their resolved target
/// cannot be proven safe.
#[must_use]
pub fn conflicting_image_volume(info: &Value) -> Option<String> {
    let volumes = info.pointer("/Config/Volumes")?.as_object()?;
    let injection = Path::new(WORKER_BIN_MOUNT);
    let workspace = Path::new("/workspace");
    for declared in volumes.keys() {
        let path = Path::new(declared);
        if !path.is_absolute()
            || path
                .components()
                .any(|component| matches!(component, Component::ParentDir))
            || path.starts_with(injection)
            || injection.starts_with(path)
            || path.starts_with(workspace)
            || workspace.starts_with(path)
        {
            return Some(declared.clone());
        }
    }
    None
}

/// Whether an image-declared label would collide with the Supervisor's own
/// ownership, transfer, or reset labels on the container.
///
/// Docker merges an image's labels into its containers. A business image that
/// declares any `neha.` label could make the Supervisor's ownership filters
/// misclassify the Worker, so an injected image may not declare one.
#[must_use]
pub fn conflicting_image_label(info: &Value) -> Option<String> {
    let labels = info.pointer("/Config/Labels")?.as_object()?;
    labels
        .keys()
        .find(|name| name.starts_with("neha."))
        .cloned()
}

/// The one-shot container that installs the Worker binary into its volume.
///
/// Docker creates the volume root-owned. The installer needs no network,
/// capabilities or shell, and leaves only the bundle writable during setup.
#[must_use]
pub fn init_container_config(image_id: &str, volume: &str) -> Value {
    json!({
        "Image": image_id,
        "User": "0:0",
        "Entrypoint": [WORKER_BIN_IMAGE_BINARY],
        "Cmd": [WORKER_BIN_INSTALL_ARG, WORKER_BIN_MOUNT],
        "WorkingDir": "/",
        "HostConfig": {
            "Mounts": [{
                "Type": "volume",
                "Source": volume,
                "Target": WORKER_BIN_MOUNT,
            }],
            "ReadonlyRootfs": true,
            "Tmpfs": {"/tmp": "rw,noexec,nosuid,nodev,size=16m"},
            "CapDrop": ["ALL"],
            "SecurityOpt": ["no-new-privileges"],
            "NetworkMode": "none",
            "Init": true,
            "RestartPolicy": {"Name": "no"},
        },
    })
}

async fn resolve_image_id(
    docker: &dyn Docker,
    reference: &ImageReference,
    pull_missing: bool,
) -> Result<String, Error> {
    if let Some(image_id) = inspect_image(docker, reference).await? {
        return Ok(image_id);
    }
    if !pull_missing {
        return Err(Error::Docker(format!(
            "the Worker binary image {:?} is not available; pull it before starting the Supervisor",
            reference.inspect_name()
        )));
    }
    let pulled = pull_image(docker, reference).await;
    match inspect_image(docker, reference).await? {
        Some(image_id) => Ok(image_id),
        None => Err(Error::Docker(match pulled {
            Ok(()) => format!(
                "Docker still reports no Worker binary image {:?} after pulling it",
                reference.inspect_name()
            ),
            Err(error) => format!(
                "the Worker binary image {:?} could not be pulled: {error}",
                reference.inspect_name()
            ),
        })),
    }
}

async fn ensure_volume(docker: &dyn Docker, volume: &str, image_id: &str) -> Result<(), Error> {
    // `/volumes/create` returns a same-named volume unchanged, so the returned
    // labels are the ownership check; a concurrent creator that wins the race
    // is refused exactly like a pre-existing foreign volume.
    let body = json!({"Name": volume, "Labels": labels(image_id)});
    let created = docker
        .call(DockerRequest::post("/volumes/create").json(body))
        .await?;
    if !owns_volume(&created, volume, image_id) {
        return Err(Error::Docker(format!(
            "the Worker binary volume {volume:?} does not belong to image {image_id:?}"
        )));
    }
    Ok(())
}

async fn install(docker: &dyn Docker, volume: &str, image_id: &str) -> Result<(), Error> {
    let created = docker
        .call(
            DockerRequest::post("/containers/create").json(init_container_config(image_id, volume)),
        )
        .await?;
    let id = created
        .get("Id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            Error::Docker("Docker did not return the Worker binary installer id".to_owned())
        })?;
    let installed = async {
        docker
            .call(DockerRequest::post(format!(
                "/containers/{}/start",
                crate::docker::encode_component(id)
            )))
            .await?;
        let status = wait_container(docker, id).await?;
        if status == 0 {
            Ok(())
        } else {
            Err(Error::Docker(format!(
                "the Worker binary installer exited with status {status}"
            )))
        }
    }
    .await;
    let removed = remove_container(docker, id).await;
    match (installed, removed) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(error)) => Err(Error::from(DockerError::transport(format!(
            "the Worker binary installer container could not be removed: {error}"
        )))),
        (Err(error), _) => Err(error),
    }
}

/// Resolves the configured image, verifies its volume belongs to that exact
/// image, and always re-runs the idempotent install before serving.
pub async fn prepare(
    docker: &dyn Docker,
    image: &str,
    pull_missing: bool,
) -> Result<WorkerBin, Error> {
    let reference = ImageReference::parse(image).map_err(Error::from)?;
    let image_id = resolve_image_id(docker, &reference, pull_missing).await?;
    let volume = volume_name(&image_id)?;
    ensure_volume(docker, &volume, &image_id).await?;
    install(docker, &volume, &image_id).await?;
    Ok(WorkerBin {
        image: image_id,
        volume,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    use futures_util::future::BoxFuture;
    use serde_json::json;

    use crate::docker::{DockerMethod, encode_component};

    const IMAGE_ID: &str =
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[derive(Default)]
    struct State {
        images: HashMap<String, String>,
        volume: Option<Value>,
        containers: HashMap<String, Value>,
        installer_bodies: Vec<Value>,
        calls: Vec<DockerRequest>,
        pulls: Vec<DockerRequest>,
        after_pull: Option<(String, String)>,
        installer_exit: i64,
        next_id: u64,
        remove_fails: bool,
    }

    #[derive(Default)]
    struct Fake {
        state: Mutex<State>,
    }

    impl Fake {
        fn seed_image(&self, reference: &str, id: &str) {
            self.state
                .lock()
                .unwrap()
                .images
                .insert(reference.to_owned(), id.to_owned());
        }

        fn seed_volume(&self, name: &str, labels: Value) {
            self.state.lock().unwrap().volume = Some(json!({"Name": name, "Labels": labels}));
        }

        fn calls(&self) -> Vec<DockerRequest> {
            self.state.lock().unwrap().calls.clone()
        }

        fn handle(&self, request: &DockerRequest) -> Result<Value, DockerError> {
            let path = request.path.as_str();
            if request.method == DockerMethod::Get
                && let Some(name) = path
                    .strip_prefix("/images/")
                    .and_then(|rest| rest.strip_suffix("/json"))
            {
                let name = decode(name);
                return match self.state.lock().unwrap().images.get(&name) {
                    Some(id) => Ok(json!({"Id": id})),
                    None => Err(DockerError::http(request, 404, "no such image")),
                };
            }
            if request.method == DockerMethod::Post && path == "/volumes/create" {
                let mut state = self.state.lock().unwrap();
                if let Some(existing) = &state.volume {
                    return Ok(existing.clone());
                }
                let body = request.body.clone().unwrap_or(Value::Null);
                let created = json!({"Name": body["Name"], "Labels": body["Labels"]});
                state.volume = Some(created.clone());
                return Ok(created);
            }
            if request.method == DockerMethod::Post && path == "/containers/create" {
                let mut state = self.state.lock().unwrap();
                state.next_id += 1;
                let id = format!("installer-{}", state.next_id);
                state
                    .containers
                    .insert(id.clone(), json!({"Running": false}));
                state
                    .installer_bodies
                    .push(request.body.clone().unwrap_or(Value::Null));
                return Ok(json!({"Id": id}));
            }
            if request.method == DockerMethod::Post
                && let Some(id) = path
                    .strip_prefix("/containers/")
                    .and_then(|rest| rest.strip_suffix("/start"))
            {
                let state = self.state.lock().unwrap();
                let exists = state.containers.contains_key(id);
                if !exists {
                    return Err(DockerError::http(request, 404, "no such container"));
                }
                return Ok(Value::Null);
            }
            if request.method == DockerMethod::Post
                && let Some(id) = path
                    .strip_prefix("/containers/")
                    .and_then(|rest| rest.strip_suffix("/wait"))
            {
                let state = self.state.lock().unwrap();
                if !state.containers.contains_key(id) {
                    return Err(DockerError::http(request, 404, "no such container"));
                }
                return Ok(json!({"StatusCode": state.installer_exit}));
            }
            if request.method == DockerMethod::Delete
                && let Some(id) = path
                    .strip_prefix("/containers/")
                    .map(|rest| rest.split('?').next().unwrap_or(rest))
            {
                let mut state = self.state.lock().unwrap();
                if state.remove_fails {
                    return Err(DockerError::http(request, 500, "cannot remove"));
                }
                state.containers.remove(id);
                return Ok(Value::Null);
            }
            Err(DockerError::http(request, 404, "unexpected request"))
        }
    }

    impl Docker for Fake {
        fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>> {
            Box::pin(async move {
                self.state.lock().unwrap().calls.push(request.clone());
                self.handle(&request)
            })
        }

        fn stream<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<(), DockerError>> {
            Box::pin(async move {
                let mut state = self.state.lock().unwrap();
                state.pulls.push(request);
                if let Some((reference, id)) = state.after_pull.clone() {
                    state.images.insert(reference, id);
                }
                Ok(())
            })
        }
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

    #[test]
    fn the_volume_name_is_the_resolved_sha256_digest() {
        let name = volume_name(IMAGE_ID).unwrap();
        assert_eq!(name, format!("neha-worker-bin-{}", "a".repeat(64)));
        assert!(volume_name("image-sha").is_err());
        assert!(volume_name(&format!("sha256:{}", "a".repeat(63))).is_err());
        assert!(volume_name(&format!("sha256:{}", "g".repeat(64))).is_err());
    }

    #[test]
    fn image_declarations_must_not_shadow_mounts_or_claim_supervisor_labels() {
        for path in [
            "/opt/neha/bin",
            "/opt/neha/bin/nft",
            "/opt",
            "/",
            "/workspace",
            "/workspace/sub",
            "relative",
            "/opt/neha/bin/../bin",
        ] {
            let info = json!({"Config": {"Volumes": {path: {}}}});
            assert_eq!(
                conflicting_image_volume(&info).as_deref(),
                Some(path),
                "{path:?} must be refused"
            );
        }
        for path in [
            "/var/lib/neha",
            "/tmp",
            "/workspace-other",
            "/opt/neha/binaries",
        ] {
            let info = json!({"Config": {"Volumes": {path: {}}}});
            assert_eq!(conflicting_image_volume(&info), None, "{path:?}");
        }
        assert_eq!(
            conflicting_image_volume(&json!({"Config": {"Volumes": null}})),
            None
        );
        let info = json!({"Config": {"Labels": {
            "neha.transfer": "1",
            "org.neha.egress-guard": "1",
        }}});
        assert_eq!(
            conflicting_image_label(&info).as_deref(),
            Some("neha.transfer")
        );
        let info = json!({"Config": {"Labels": {
            "org.neha.egress-guard": "1",
            "com.example.neha": "1",
        }}});
        assert_eq!(conflicting_image_label(&info), None);
    }

    #[tokio::test]
    async fn prepare_installs_from_the_immutable_id_and_always_re_runs() {
        let fake = Fake::default();
        fake.seed_image("worker-bin:test", IMAGE_ID);
        let bin = prepare(&fake, "worker-bin:test", false).await.unwrap();
        assert_eq!(bin.image, IMAGE_ID);
        assert_eq!(bin.volume, format!("neha-worker-bin-{}", "a".repeat(64)));
        let volume_create = fake
            .calls()
            .into_iter()
            .find(|call| call.path == "/volumes/create")
            .unwrap();
        let volume = volume_create.body.unwrap();
        assert_eq!(volume["Name"], bin.volume);
        assert_eq!(volume["Labels"][WORKER_BIN_LABEL], "1");
        assert_eq!(volume["Labels"][WORKER_BIN_IMAGE_LABEL], IMAGE_ID);

        let bodies = fake.state.lock().unwrap().installer_bodies.clone();
        assert_eq!(bodies.len(), 1);
        let installer = &bodies[0];
        assert_eq!(installer["Image"], IMAGE_ID);
        assert_eq!(installer["User"], "0:0");
        assert_eq!(installer["Entrypoint"], json!([WORKER_BIN_IMAGE_BINARY]));
        assert_eq!(
            installer["Cmd"],
            json!([WORKER_BIN_INSTALL_ARG, WORKER_BIN_MOUNT])
        );
        assert_eq!(
            installer["HostConfig"]["Mounts"],
            json!([{
                "Type": "volume",
                "Source": bin.volume,
                "Target": WORKER_BIN_MOUNT,
            }])
        );
        assert_eq!(installer["HostConfig"]["ReadonlyRootfs"], true);
        assert_eq!(installer["HostConfig"]["CapDrop"], json!(["ALL"]));
        assert_eq!(installer["HostConfig"]["NetworkMode"], "none");
        assert!(fake.state.lock().unwrap().containers.is_empty());

        prepare(&fake, "worker-bin:test", false).await.unwrap();
        let state = fake.state.lock().unwrap();
        assert_eq!(state.installer_bodies.len(), 2, "startup re-runs install");
        assert_eq!(
            state
                .calls
                .iter()
                .filter(|call| call.path == "/volumes/create")
                .count(),
            2,
            "the idempotent volume create is verified again"
        );
    }

    #[tokio::test]
    async fn prepare_refuses_a_foreign_volume_before_starting_an_installer() {
        let fake = Fake::default();
        fake.seed_image("worker-bin:test", IMAGE_ID);
        let volume = volume_name(IMAGE_ID).unwrap();
        fake.seed_volume(&volume, json!({"neha.worker-bin": "1"}));
        let error = prepare(&fake, "worker-bin:test", false).await.unwrap_err();
        assert!(matches!(error, Error::Docker(_)), "{error:?}");
        let state = fake.state.lock().unwrap();
        assert!(state.installer_bodies.is_empty());
        assert!(state.pulls.is_empty());
        assert!(
            !state
                .calls
                .iter()
                .any(|call| call.path.starts_with("/containers/"))
        );
    }

    #[tokio::test]
    async fn a_missing_binary_image_is_not_pulled_offline_and_is_pulled_once_online() {
        let offline = Fake::default();
        let error = prepare(&offline, "worker-bin:test", false)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Docker(_)), "{error:?}");
        assert!(offline.state.lock().unwrap().pulls.is_empty());
        assert!(
            !offline
                .state
                .lock()
                .unwrap()
                .calls
                .iter()
                .any(|call| call.path == "/volumes/create")
        );

        let online = Fake::default();
        online.state.lock().unwrap().after_pull =
            Some(("worker-bin:test".to_owned(), IMAGE_ID.to_owned()));
        prepare(&online, "worker-bin:test", true).await.unwrap();
        let state = online.state.lock().unwrap();
        assert_eq!(state.pulls.len(), 1);
        assert_eq!(
            state.pulls[0].path,
            format!(
                "/images/create?fromImage={}&tag=test",
                encode_component("worker-bin")
            )
        );
        assert_eq!(state.installer_bodies.len(), 1);
    }

    #[tokio::test]
    async fn a_failed_installer_is_removed_and_the_next_startup_retries() {
        let fake = Fake::default();
        fake.seed_image("worker-bin:test", IMAGE_ID);
        fake.state.lock().unwrap().installer_exit = 1;
        assert!(matches!(
            prepare(&fake, "worker-bin:test", false).await,
            Err(Error::Docker(_))
        ));
        assert!(
            fake.state.lock().unwrap().containers.is_empty(),
            "the failed installer container is removed"
        );

        fake.state.lock().unwrap().installer_exit = 0;
        prepare(&fake, "worker-bin:test", false).await.unwrap();
        let state = fake.state.lock().unwrap();
        assert_eq!(state.installer_bodies.len(), 2);
        assert!(state.containers.is_empty());
    }
}
