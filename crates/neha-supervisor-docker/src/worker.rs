//! The container a Hosted Computer runs in.
//!
//! One pure function builds the create request. It owns the Worker's security
//! boundary: no port, a read-only root, a private `/tmp`, no capabilities, and
//! exactly one mount — the Computer's own named volume at `/workspace`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{Resources, is_docker_name};

/// The positive marker every container and volume this Supervisor creates
/// carries.
///
/// A containerized deployment labels its Workers with `neha.worker=1` and may
/// share the machine and the Docker engine with this Supervisor. A cleanup
/// that listed every Worker on the engine would therefore stop that
/// deployment's Workers, so every enumeration filters on this marker instead.
pub const LOCAL_OWNER_LABEL: &str = "neha.local.supervisor";

/// The value of [`LOCAL_OWNER_LABEL`].
pub const LOCAL_OWNER_VALUE: &str = "1";

/// The `key=value` ownership marker, as a label filter names it.
#[must_use]
pub fn local_owner_label() -> String {
    format!("{LOCAL_OWNER_LABEL}={LOCAL_OWNER_VALUE}")
}

/// The labels that mark a Worker container or Workspace volume as this
/// Supervisor's for one Computer (and, for a hosted Space, that Space).
#[must_use]
pub fn owner_labels(computer: &str, space_id: Option<&str>) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::from([
        ("neha.worker".to_owned(), "1".to_owned()),
        ("neha.computer".to_owned(), computer.to_owned()),
        (LOCAL_OWNER_LABEL.to_owned(), LOCAL_OWNER_VALUE.to_owned()),
    ]);
    if let Some(space_id) = space_id {
        labels.insert("neha.space_id".to_owned(), space_id.to_owned());
    }
    labels
}

/// Whether a volume inspect answer is the Workspace volume this Supervisor
/// created for exactly this Computer (and Space).
///
/// This is the one ownership test every path that mounts, clears, or removes a
/// single Workspace volume uses. A volume whose name collides with another
/// deployment's — or with a hand-made volume — lacks the marker, names another
/// Computer or Space, and never matches.
#[must_use]
pub fn owns_volume(info: &Value, computer: &str, space_id: Option<&str>) -> bool {
    let Some(labels) = info.get("Labels").and_then(Value::as_object) else {
        return false;
    };
    let expected = owner_labels(computer, space_id)
        .iter()
        .all(|(name, value)| labels.get(name).and_then(Value::as_str) == Some(value.as_str()));
    // The Space is part of the identity, not an optional extra: a hosted
    // Space's volume carries `neha.space_id`, a Local Space's must not. A
    // same-name local volume that names another Space is another deployment's
    // Workspace and is never mounted, cleared, or removed.
    let space_matches = match space_id {
        Some(_) => true,
        None => !labels.contains_key("neha.space_id"),
    };
    expected && space_matches
}

/// The container name of one Computer's Worker.
#[must_use]
pub fn container_name(computer: &str) -> String {
    format!("neha-worker-{computer}")
}

/// The named volume that holds one Computer's Workspace.
///
/// A hosted Space's Computer gets a volume per Space and Computer; a Local
/// Space's gets one per Computer. The shared volume root is never a Worker
/// mount, so one Computer cannot read another's files.
#[must_use]
pub fn volume_name(prefix: &str, space_id: Option<&str>, computer: &str) -> String {
    match space_id {
        Some(space_id) => format!("{prefix}-{space_id}-{computer}"),
        None => format!("{prefix}-{computer}"),
    }
}

/// Everything a create request contributes, before Docker sees it.
#[derive(Clone, Copy, Debug)]
pub struct CreateWorker<'a> {
    /// The Computer identifier.
    pub computer: &'a str,
    /// The deployment-relative Workspace name the Space recorded.
    pub workspace: &'a str,
    /// The hosted Space identifier, when the Worker belongs to one.
    pub space_id: Option<&'a str>,
    /// The public Host the Space expects, when it has one.
    pub public_host: Option<&'a str>,
    /// The Computer token the Worker connects out with.
    pub token: &'a str,
    /// The image the Space asks for, overriding the Supervisor's default.
    pub image: Option<&'a str>,
}

/// The Supervisor settings that do not depend on one Space.
#[derive(Clone, Debug)]
pub struct WorkerTarget {
    /// The image used when the Space names none.
    pub image: String,
    /// The prefix of each Computer's Workspace volume.
    pub volume_prefix: String,
    /// The Docker network the Worker joins.
    pub network: String,
    /// Entries for `host.docker.internal`, resolved by the platform.
    pub extra_hosts: Vec<String>,
    /// The URL a container uses to reach the Space through the bridge.
    pub space_url: String,
    /// The Host the Worker presents to the Space.
    pub worker_host: String,
    /// The resources every Worker receives.
    pub resources: Resources,
}

/// The create request and names for one Worker.
#[derive(Clone, Debug, Serialize)]
pub struct WorkerPlan {
    /// The container name.
    pub container: String,
    /// The Workspace volume name.
    pub volume: String,
    /// The Docker create body.
    pub config: CreateContainer,
}

/// One refused create request.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct WorkerError(String);

impl WorkerError {
    fn bad(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Builds the create request for one Worker.
///
/// The token and Workspace name are validated before Docker is asked for
/// anything, so a malformed request cannot leave a volume or a container
/// behind.
pub fn plan_worker(
    request: &CreateWorker<'_>,
    target: &WorkerTarget,
) -> Result<WorkerPlan, WorkerError> {
    if !identifier(request.computer) {
        return Err(WorkerError::bad("computer is not an identifier"));
    }
    if let Some(space_id) = request.space_id
        && !identifier(space_id)
    {
        return Err(WorkerError::bad("space is not an identifier"));
    }
    let expected = match request.space_id {
        Some(space_id) => format!("spaces/{space_id}/workspaces/{}", request.computer),
        None => format!("workspaces/{}", request.computer),
    };
    if request.workspace != expected {
        return Err(WorkerError::bad(match request.space_id {
            Some(_) => "workspace does not belong to the Space",
            None => "workspace does not belong to the Computer",
        }));
    }
    if request.token.is_empty() {
        return Err(WorkerError::bad("token is required"));
    }
    if let Some(public_host) = request.public_host {
        validate_public_host(public_host)?;
    }
    let image = match request.image.map(str::trim) {
        Some("") => {
            return Err(WorkerError::bad("worker image is required when provided"));
        }
        Some(image) => image.to_owned(),
        None => target.image.clone(),
    };
    let volume = volume_name(&target.volume_prefix, request.space_id, request.computer);
    if !is_docker_name(&volume) {
        return Err(WorkerError::bad(
            "the Workspace volume name is not a Docker volume name",
        ));
    }
    let labels = owner_labels(request.computer, request.space_id);
    let environment = vec![
        format!("NEHA_WORKER_SPACE_URL={}", target.space_url),
        format!("NEHA_WORKER_HOST={}", target.worker_host),
        format!("NEHA_WORKER_COMPUTER={}", request.computer),
        format!("NEHA_WORKER_TOKEN={}", request.token),
        "NEHA_WORKER_WORKSPACE=/workspace".to_owned(),
    ];
    let config = CreateContainer {
        image,
        env: environment,
        working_dir: "/workspace".to_owned(),
        labels,
        host_config: HostConfig {
            mounts: vec![Mount {
                kind: "volume".to_owned(),
                source: volume.clone(),
                target: "/workspace".to_owned(),
            }],
            readonly_rootfs: true,
            tmpfs: BTreeMap::from([("/tmp".to_owned(), "rw,noexec,nosuid,size=256m".to_owned())]),
            cap_drop: vec!["ALL".to_owned()],
            security_opt: vec!["no-new-privileges".to_owned()],
            network_mode: target.network.clone(),
            extra_hosts: target.extra_hosts.clone(),
            memory: target.resources.memory_bytes,
            nano_cpus: target.resources.nano_cpus,
            pids_limit: target.resources.pids_limit,
            shm_size: target.resources.shm_bytes,
            init: true,
            restart_policy: RestartPolicy {
                name: "no".to_owned(),
            },
        },
    };
    Ok(WorkerPlan {
        container: container_name(request.computer),
        volume,
        config,
    })
}

/// The body of `POST /containers/create`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct CreateContainer {
    /// The image reference.
    pub image: String,
    /// The five Worker environment entries.
    pub env: Vec<String>,
    /// The directory the Worker starts in.
    pub working_dir: String,
    /// The labels that identify the Worker.
    pub labels: BTreeMap<String, String>,
    /// Isolation, resources, and the one mount.
    pub host_config: HostConfig,
}

/// The isolation and resource limits of a Worker.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct HostConfig {
    /// The Computer's Workspace volume.
    pub mounts: Vec<Mount>,
    /// The worker cannot write its own root filesystem.
    pub readonly_rootfs: bool,
    /// A private, non-executable `/tmp`.
    pub tmpfs: BTreeMap<String, String>,
    /// No Linux capability is retained.
    pub cap_drop: Vec<String>,
    /// A setuid binary gains no privilege.
    pub security_opt: Vec<String>,
    /// The network the Worker joins.
    pub network_mode: String,
    /// The host name containers use to reach the bridge.
    pub extra_hosts: Vec<String>,
    /// The memory limit in bytes.
    pub memory: i64,
    /// The CPU limit in billionths.
    pub nano_cpus: i64,
    /// The process and thread limit.
    pub pids_limit: i64,
    /// The `/dev/shm` size in bytes.
    pub shm_size: i64,
    /// Docker reaps the Worker's orphans.
    pub init: bool,
    /// A Worker never restarts by itself.
    pub restart_policy: RestartPolicy,
}

/// One volume mounted into a Worker.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Mount {
    /// Always `volume`; a host path is never mounted.
    #[serde(rename = "Type")]
    pub kind: String,
    /// The named volume.
    pub source: String,
    /// The fixed mount point inside the Worker.
    pub target: String,
}

/// Docker's restart policy.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RestartPolicy {
    /// `no`, so stopping a Worker is final.
    pub name: String,
}

/// The body of the reset helper's create request.
///
/// The helper mounts only the Computer's volume, starts the worker image with
/// its entrypoint replaced by a shell, clears the mount, and exits. It joins no
/// network and keeps no capability beyond what root needs to unlink files.
/// The Supervisor removes it after reading its exit status; it never removes
/// itself, because a helper that outran its caller would turn a cleared
/// Workspace into a failed reset.
#[must_use]
pub fn reset_container_config(image: &str, volume: &str) -> serde_json::Value {
    json!({
        "Image": image,
        // Only this Supervisor removes the helper. The marker keeps a leftover
        // helper identifiable without making it look like a Worker.
        "Labels": {LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE},
        "Entrypoint": ["/bin/sh", "-c"],
        "Cmd": ["rm -rf -- /workspace/* /workspace/.[!.]* /workspace/..?* && chown 10001:10001 /workspace"],
        "User": "0:0",
        "WorkingDir": "/",
        "HostConfig": {
            "Mounts": [{"Type": "volume", "Source": volume, "Target": "/workspace"}],
            "ReadonlyRootfs": true,
            "Tmpfs": {"/tmp": "rw,noexec,nosuid,size=16m"},
            // Root with every other capability dropped; these three only let
            // the one-shot helper empty and re-own this Workspace mount.
            "CapDrop": ["ALL"],
            "CapAdd": ["DAC_OVERRIDE", "FOWNER", "CHOWN"],
            "SecurityOpt": ["no-new-privileges"],
            "NetworkMode": "none",
        },
    })
}

/// The label filter that lists every Worker of one Space.
#[must_use]
pub fn space_worker_filters(space_id: &str) -> serde_json::Value {
    json!({"label": [
        "neha.worker=1",
        format!("neha.space_id={space_id}"),
        local_owner_label(),
    ]})
}

/// The label filter that lists every Worker this Supervisor created.
#[must_use]
pub fn local_worker_filters() -> serde_json::Value {
    json!({"label": ["neha.worker=1", local_owner_label()]})
}

/// The label filter that lists every Workspace volume of one Space that this
/// Supervisor created.
#[must_use]
pub fn space_volume_filters(space_id: &str) -> serde_json::Value {
    json!({"label": [
        "neha.worker=1",
        format!("neha.space_id={space_id}"),
        local_owner_label(),
    ]})
}

/// Whether a value is a canonical lowercase UUID.
///
/// The Supervisor accepts only the spelling the Space writes, so a newline or
/// an uppercase variant can never become a different container label.
#[must_use]
pub fn identifier(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_hexdigit() || byte.is_ascii_uppercase() {
                    return false;
                }
            }
        }
    }
    true
}

fn validate_public_host(value: &str) -> Result<(), WorkerError> {
    if value.is_empty() || value.contains('/') || value.chars().any(char::is_whitespace) {
        return Err(WorkerError::bad("public host is not a host"));
    }
    if let Some((host, port)) = value.rsplit_once(':')
        && !host.is_empty()
    {
        if host.contains(':') {
            return Err(WorkerError::bad("public host is not a host"));
        }
        if port.parse::<u16>().map_or(true, |port| port == 0) {
            return Err(WorkerError::bad("public host port is not valid"));
        }
    }
    if value.starts_with(':') {
        return Err(WorkerError::bad("public host is not a host"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";
    const SPACE: &str = "01a22339-d491-72c4-96c4-aa076e308e2f";

    fn target() -> WorkerTarget {
        WorkerTarget {
            image: "ghcr.io/suraciii/neha-worker:2026.12.1".to_owned(),
            volume_prefix: "neha-local-ws".to_owned(),
            network: "neha-local-workers".to_owned(),
            extra_hosts: vec!["host.docker.internal:172.29.0.1".to_owned()],
            space_url: "http://host.docker.internal:8790".to_owned(),
            worker_host: "localhost:7337".to_owned(),
            resources: Resources::default(),
        }
    }

    fn request<'a>(workspace: &'a str) -> CreateWorker<'a> {
        CreateWorker {
            computer: COMPUTER,
            workspace,
            space_id: None,
            public_host: None,
            token: "computer-token",
            image: None,
        }
    }

    fn value(plan: &WorkerPlan) -> serde_json::Value {
        serde_json::to_value(&plan.config).unwrap()
    }

    #[test]
    fn a_worker_has_no_public_port_and_only_its_workspace() {
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target()).unwrap();
        assert_eq!(plan.container, format!("neha-worker-{COMPUTER}"));
        assert_eq!(plan.volume, format!("neha-local-ws-{COMPUTER}"));
        let config = value(&plan);
        assert_eq!(config["Image"], target().image);
        assert_eq!(config["WorkingDir"], "/workspace");
        let host = &config["HostConfig"];
        assert_eq!(
            host["Mounts"],
            json!([{"Type": "volume", "Source": plan.volume, "Target": "/workspace"}])
        );
        assert_eq!(host["ReadonlyRootfs"], true);
        assert_eq!(host["Tmpfs"]["/tmp"], "rw,noexec,nosuid,size=256m");
        assert_eq!(host["CapDrop"], json!(["ALL"]));
        assert_eq!(host["SecurityOpt"], json!(["no-new-privileges"]));
        assert_eq!(host["NetworkMode"], "neha-local-workers");
        assert_eq!(
            host["ExtraHosts"],
            json!(["host.docker.internal:172.29.0.1"])
        );
        assert_eq!(host["RestartPolicy"], json!({"Name": "no"}));
        assert_eq!(host["Memory"], 2 * 1024 * 1024 * 1024_i64);
        assert_eq!(host["NanoCpus"], 2_000_000_000_i64);
        assert_eq!(host["PidsLimit"], 2048);
        assert_eq!(host["ShmSize"], 256 * 1024 * 1024_i64);
        assert_eq!(host["Init"], true);
        assert!(host.get("PortBindings").is_none());
        assert!(host.get("Binds").is_none());
        assert_eq!(
            config["Labels"],
            json!({
                "neha.computer": COMPUTER,
                "neha.local.supervisor": "1",
                "neha.worker": "1",
            })
        );
    }

    #[test]
    fn a_worker_presents_the_bridge_credentials_and_host() {
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target()).unwrap();
        let env = value(&plan)["Env"].clone();
        assert_eq!(
            env,
            json!([
                "NEHA_WORKER_SPACE_URL=http://host.docker.internal:8790",
                "NEHA_WORKER_HOST=localhost:7337",
                format!("NEHA_WORKER_COMPUTER={COMPUTER}"),
                "NEHA_WORKER_TOKEN=computer-token",
                "NEHA_WORKER_WORKSPACE=/workspace",
            ])
        );
    }

    #[test]
    fn the_image_precedence_is_request_then_supervisor_default() {
        let workspace = format!("workspaces/{COMPUTER}");
        let mut with_image = request(&workspace);
        with_image.image = Some("neha-worker:dev");
        let plan = plan_worker(&with_image, &target()).unwrap();
        assert_eq!(value(&plan)["Image"], "neha-worker:dev");

        let workspace = format!("workspaces/{COMPUTER}");
        let mut blank = request(&workspace);
        blank.image = Some("  ");
        assert!(plan_worker(&blank, &target()).is_err());
    }

    #[test]
    fn a_workspace_must_belong_to_its_computer_and_space() {
        for workspace in [
            format!("workspaces/{SPACE}"),
            format!("workspaces/{COMPUTER}/"),
            format!("spaces/{SPACE}/workspaces/{COMPUTER}"),
            "workspaces/not-an-identifier".to_owned(),
        ] {
            assert!(
                plan_worker(&request(&workspace), &target()).is_err(),
                "{workspace} must be refused"
            );
        }

        let hosted_workspace = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        let mut hosted = request(&hosted_workspace);
        hosted.space_id = Some(SPACE);
        let plan = plan_worker(&hosted, &target()).unwrap();
        assert_eq!(plan.volume, format!("neha-local-ws-{SPACE}-{COMPUTER}"));
        assert_eq!(
            value(&plan)["Labels"],
            json!({
                "neha.computer": COMPUTER,
                "neha.local.supervisor": "1",
                "neha.space_id": SPACE,
                "neha.worker": "1"
            })
        );

        let wrong_workspace = format!("spaces/{COMPUTER}/workspaces/{COMPUTER}");
        let mut wrong_space = hosted;
        wrong_space.workspace = &wrong_workspace;
        assert!(plan_worker(&wrong_space, &target()).is_err());
    }

    #[test]
    fn identifiers_are_canonical_lowercase_uuids() {
        assert!(identifier(COMPUTER));
        assert!(!identifier(&COMPUTER.to_uppercase()));
        assert!(!identifier(&format!("{COMPUTER}\n")));
        assert!(!identifier("01a22339d49172c496c4aa076e308e2e"));
        assert!(!identifier(""));
    }

    #[test]
    fn a_public_host_is_a_host_and_an_optional_port() {
        let workspace = format!("workspaces/{COMPUTER}");
        for host in [
            "localhost",
            "neha.example.com:8443",
            "neha-abc.localhost:7337",
        ] {
            let mut request = request(&workspace);
            request.public_host = Some(host);
            assert!(plan_worker(&request, &target()).is_ok(), "{host}");
        }
        for host in ["", "a/b", "a b", "localhost:0", "localhost:not-a-port"] {
            let mut request = request(&workspace);
            request.public_host = Some(host);
            assert!(plan_worker(&request, &target()).is_err(), "{host}");
        }
    }

    #[test]
    fn a_reset_helper_only_mounts_the_workspace() {
        let config = reset_container_config("neha-worker:dev", "neha-local-ws-example");
        assert_eq!(
            config["Labels"],
            json!({LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE})
        );
        assert_eq!(config["Entrypoint"], json!(["/bin/sh", "-c"]));
        assert_eq!(config["User"], "0:0");
        assert_eq!(
            config["HostConfig"]["Mounts"],
            json!([{"Type": "volume", "Source": "neha-local-ws-example", "Target": "/workspace"}])
        );
        assert_eq!(config["HostConfig"]["NetworkMode"], "none");
        assert!(config["HostConfig"].get("AutoRemove").is_none());
        assert_eq!(config["HostConfig"]["ReadonlyRootfs"], true);
        assert_eq!(config["HostConfig"]["CapDrop"], json!(["ALL"]));
        assert_eq!(
            config["HostConfig"]["CapAdd"],
            json!(["DAC_OVERRIDE", "FOWNER", "CHOWN"])
        );
        assert!(config["HostConfig"].get("Binds").is_none());
    }

    #[test]
    fn the_space_filter_names_the_worker_label_and_space() {
        assert_eq!(
            space_worker_filters(SPACE),
            json!({"label": [
                "neha.worker=1",
                format!("neha.space_id={SPACE}"),
                "neha.local.supervisor=1",
            ]})
        );
    }

    #[test]
    fn the_local_filters_name_only_this_supervisors_resources() {
        // The ownership marker is what separates this Supervisor's Workers
        // and volumes from a containerized deployment's on the same engine.
        assert_eq!(
            local_worker_filters(),
            json!({"label": ["neha.worker=1", "neha.local.supervisor=1"]})
        );
        assert_eq!(
            space_volume_filters(SPACE),
            json!({"label": [
                "neha.worker=1",
                format!("neha.space_id={SPACE}"),
                "neha.local.supervisor=1",
            ]})
        );
    }
}
