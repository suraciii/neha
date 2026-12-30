//! The container a Hosted Computer runs in.
//!
//! One pure function builds the create request. It owns the Worker's security
//! boundary: non-root UID/GID `10001:10001`, no published port, a read-only
//! root, a private `noexec,nosuid,nodev` `/tmp`, no Linux capabilities, and
//! exactly one Workspace mount (per-Computer volume, host bind mount, or
//! shared-volume `Subpath`). In Standalone `auto` egress mode the one
//! exception is the startup guard: the container starts as `0:0` with only
//! the capabilities the guard needs so the Worker can install its network
//! policy before dropping back to `10001:10001`.

use std::collections::BTreeMap;

use neha::cluster::{PublicHostError, WorkerImageAllowlist, expected_workspace, valid_identifier};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{Resources, RuntimeMode, StorageBackend, is_docker_name};
use crate::worker_bin::{
    WORKER_BIN_BINARY, WORKER_BIN_CLEANUP_ARG, WORKER_BIN_IMAGE_BINARY, WORKER_BIN_MOUNT,
};
use crate::workspace::{host_bind_path, volume_subpath_for};

/// The positive marker every Local-mode container and volume carries.
///
/// A containerized Standalone deployment labels its Workers with
/// `neha.worker=1` (and no local marker) and may share the machine and Docker
/// engine with a Local Supervisor. Local mode requires this marker; Standalone
/// mode explicitly refuses containers carrying it.
pub const LOCAL_OWNER_LABEL: &str = "neha.local.supervisor";

/// The value of [`LOCAL_OWNER_LABEL`].
pub const LOCAL_OWNER_VALUE: &str = "1";

/// The requested Worker image reference recorded on every Worker container.
///
/// The Supervisor resolves tags to immutable image IDs when pulling or
/// injecting binaries, so Docker's `Config.Image` may hold a `sha256:` digest
/// rather than the reference checked against the image allowlist. Storing the
/// validated reference in this label lets start re-enforce the allowlist if
/// operator policy tightens after creation.
pub const WORKER_IMAGE_LABEL: &str = "neha.image";

/// The explicit non-root `uid:gid` passed in every Worker create request.
pub const WORKER_USER: &str = "10001:10001";

/// The positive marker every reset helper container carries.
///
/// A helper is not a Worker (`neha.worker=1`): it mounts one Workspace volume
/// only long enough to empty it. The marker lets delete and reset paths find
/// a helper left behind by a crashed Supervisor without ever mistaking a
/// Worker, or another deployment's container, for one.
pub const RESET_HELPER_LABEL: &str = "neha.reset";

/// The value of [`RESET_HELPER_LABEL`].
pub const RESET_HELPER_LABEL_VALUE: &str = "1";

/// The Computer a reset helper works for.
pub const RESET_COMPUTER_LABEL: &str = "neha.computer_id";

/// The temporary user that installs the `auto` egress policy.
///
/// The Worker daemon drops back to [`WORKER_USER`] before it serves anything;
/// the field only lets the guard apply nftables rules in the container's own
/// network namespace.
pub const WORKER_GUARD_USER: &str = "0:0";

/// The capabilities the egress guard needs while it installs the rules and
/// drops to the Worker user.
///
/// `NET_ADMIN` writes the nftables rules; `SETUID` and `SETGID` switch to
/// UID/GID 10001; `SETPCAP` clears the bounding and ambient sets so nothing
/// inside the container can take a capability back; `KILL` lets PID 1 (`tini`,
/// which remains UID 0) forward `SIGTERM` cleanly to the dropped UID 10001
/// Worker on stop. The Worker daemon itself sheds every capability before it
/// serves any Bot work.
pub const WORKER_GUARD_CAPABILITIES: [&str; 5] =
    ["NET_ADMIN", "SETUID", "SETGID", "SETPCAP", "KILL"];

/// The environment variable that asks the Worker to install its egress policy.
pub const WORKER_EGRESS_GUARD_ENV: &str = "NEHA_WORKER_EGRESS_GUARD";

/// The environment variable that configures the Worker's orphan-disconnect window.
pub const WORKER_ORPHAN_DISCONNECT_ENV: &str = "NEHA_WORKER_ORPHAN_DISCONNECT_SECONDS";

/// The image label that proves a Worker image carries the `auto` egress guard.
///
/// The Supervisor refuses any `auto` Worker image without it: an older image
/// would ignore [`WORKER_EGRESS_GUARD_ENV`] and serve unguarded, even though
/// the container was created as root with the guard capabilities.
pub const WORKER_EGRESS_GUARD_LABEL: &str = "org.neha.egress-guard";

/// The label value this Supervisor accepts.
pub const WORKER_EGRESS_GUARD_LABEL_VALUE: &str = "1";

/// The hardened tmpfs mount options for a Worker's `/tmp`.
pub const WORKER_TMPFS_OPTIONS: &str = "rw,noexec,nosuid,nodev,size=256m";

/// The Worker subcommand an injected entry point runs.
pub const WORKER_RUN_ARG: &str = "worker";

/// The `key=value` ownership marker, as a label filter names it.
#[must_use]
pub fn local_owner_label() -> String {
    format!("{LOCAL_OWNER_LABEL}={LOCAL_OWNER_VALUE}")
}

/// The labels that mark a Worker container (or Local Workspace volume) for one
/// Computer (and, for a hosted Space, that Space).
#[must_use]
pub fn owner_labels(
    mode: RuntimeMode,
    computer: &str,
    space_id: Option<&str>,
) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::from([
        ("neha.worker".to_owned(), "1".to_owned()),
        ("neha.computer".to_owned(), computer.to_owned()),
    ]);
    if mode == RuntimeMode::Local {
        labels.insert(LOCAL_OWNER_LABEL.to_owned(), LOCAL_OWNER_VALUE.to_owned());
    }
    if let Some(space_id) = space_id {
        labels.insert("neha.space_id".to_owned(), space_id.to_owned());
    }
    labels
}

/// Whether a volume inspect answer is the Workspace volume a Local Supervisor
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
    let expected = owner_labels(RuntimeMode::Local, computer, space_id)
        .iter()
        .all(|(name, value)| labels.get(name).and_then(Value::as_str) == Some(value.as_str()));
    // The Space is part of the identity, not an optional extra: a hosted
    // Space's volume carries `neha.space_id`, a Local Space's must not.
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

/// The named volume that holds one Local Computer's Workspace.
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

/// The Supervisor settings that do not depend on one request.
#[derive(Clone, Debug)]
pub struct WorkerTarget {
    /// Whether this Supervisor serves Local or Standalone mode.
    pub mode: RuntimeMode,
    /// The image used when the Space names none.
    pub image: String,
    /// Operator-approved prefixes for Worker image overrides.
    pub image_allowlist: WorkerImageAllowlist,
    /// The read-only Worker binary volume to mount at `/opt/neha/bin`, when
    /// binary injection is enabled.
    pub worker_bin_volume: Option<String>,
    /// How Workspaces are mounted into Workers.
    pub storage: StorageBackend,
    /// The Docker network the Worker joins.
    pub network: String,
    /// Entries for `host.docker.internal`, resolved by the platform (Local only).
    pub extra_hosts: Vec<String>,
    /// The URL a container uses to reach the Space.
    pub space_url: String,
    /// The default Host the Worker presents to the Space.
    pub worker_host: String,
    /// The deployment's configured `NEHA_PUBLIC_HOST`, used for domain
    /// confinement when validating hosted `public_host` overrides.
    pub public_base: Option<String>,
    /// Whether this Worker installs the Standalone `auto` egress guard.
    ///
    /// The Worker starts as root with [`WORKER_GUARD_CAPABILITIES`], applies
    /// the nftables policy in its own network namespace, and drops to
    /// [`WORKER_USER`] before the daemon serves. `restricted` and `open` keep
    /// the hardened non-root container as before.
    pub egress_guard: bool,
    /// The resources every Worker receives.
    pub resources: Resources,
}

/// The create request and names for one Worker.
#[derive(Clone, Debug, Serialize)]
pub struct WorkerPlan {
    /// The container name.
    pub container: String,
    /// The per-Computer Workspace volume name (`Some` only in Local mode).
    pub volume: Option<String>,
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
/// The token, Workspace name, `public_host`, image override, and storage mount
/// are validated before Docker is asked for anything, so a malformed request
/// cannot leave a volume, directory, or container behind.
pub fn plan_worker(
    request: &CreateWorker<'_>,
    target: &WorkerTarget,
) -> Result<WorkerPlan, WorkerError> {
    if !valid_identifier(request.computer) {
        return Err(WorkerError::bad("computer is not an identifier"));
    }
    if let Some(space_id) = request.space_id
        && !valid_identifier(space_id)
    {
        return Err(WorkerError::bad("space is not an identifier"));
    }
    if request.workspace.is_empty() {
        return Err(WorkerError::bad("workspace is required"));
    }
    let expected = expected_workspace(request.computer, request.space_id);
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
        // Standalone Workers confine hosted `public_host` values to the
        // configured deployment base. Local Workers serve one local Space and
        // confine hosted `public_host` values to the registered loopback base
        // (defaulting to `localhost` before registration, which admits both
        // `localhost` and `neha-<hash>.localhost` while still rejecting
        // off-machine domains such as `evil.example`).
        let public_base = match target.mode {
            RuntimeMode::Standalone => target.public_base.as_deref(),
            RuntimeMode::Local => target.public_base.as_deref().or(Some("localhost")),
        };
        validate_public_host(public_host, request.space_id, public_base)?;
    }
    let worker_host = match target.mode {
        RuntimeMode::Standalone => request.public_host.unwrap_or(&target.worker_host),
        RuntimeMode::Local => &target.worker_host,
    };
    let image = match request.image {
        Some(image) => {
            target
                .image_allowlist
                .check(&target.image, Some(image))
                .map_err(|error| WorkerError::bad(error.to_string()))?;
            image.trim().to_owned()
        }
        None => {
            target
                .image_allowlist
                .check(&target.image, None)
                .map_err(|error| WorkerError::bad(error.to_string()))?;
            target.image.clone()
        }
    };
    let mut workspace = workspace_mounts(&target.storage, request.computer, request.space_id)
        .map_err(|error| WorkerError::bad(error.to_string()))?;
    if let Some(worker_bin) = &target.worker_bin_volume {
        workspace.mounts.get_or_insert_with(Vec::new).push(Mount {
            kind: "volume".to_owned(),
            source: worker_bin.clone(),
            target: WORKER_BIN_MOUNT.to_owned(),
            volume_options: Some(VolumeOptions {
                subpath: None,
                no_copy: Some(true),
            }),
            read_only: Some(true),
        });
    }
    let (volume, binds, mounts) = (workspace.volume, workspace.binds, workspace.mounts);
    let injected = target.worker_bin_volume.is_some();
    let mut labels = owner_labels(target.mode, request.computer, request.space_id);
    labels.insert(WORKER_IMAGE_LABEL.to_owned(), image.clone());
    let mut environment = vec![
        format!("NEHA_WORKER_SPACE_URL={}", target.space_url),
        format!("NEHA_WORKER_HOST={worker_host}"),
        format!("NEHA_WORKER_COMPUTER={}", request.computer),
        format!("NEHA_WORKER_TOKEN={}", request.token),
        "NEHA_WORKER_WORKING_DIR=/workspace".to_owned(),
    ];
    if target.egress_guard {
        environment.push(format!("{WORKER_EGRESS_GUARD_ENV}=1"));
    }
    if let Some(seconds) = target.resources.orphan_disconnect_seconds {
        environment.push(format!("{WORKER_ORPHAN_DISCONNECT_ENV}={seconds}"));
    }
    let config = CreateContainer {
        image,
        user: if target.egress_guard {
            WORKER_GUARD_USER.to_owned()
        } else {
            WORKER_USER.to_owned()
        },
        env: environment,
        entrypoint: injected.then(|| vec![WORKER_BIN_BINARY.to_owned()]),
        cmd: injected.then(|| vec![WORKER_RUN_ARG.to_owned()]),
        working_dir: "/workspace".to_owned(),
        healthcheck: injected.then(|| Healthcheck {
            test: vec!["NONE".to_owned()],
        }),
        labels,
        host_config: HostConfig {
            binds,
            mounts,
            readonly_rootfs: true,
            tmpfs: BTreeMap::from([("/tmp".to_owned(), WORKER_TMPFS_OPTIONS.to_owned())]),
            cap_drop: vec!["ALL".to_owned()],
            cap_add: if target.egress_guard {
                WORKER_GUARD_CAPABILITIES
                    .iter()
                    .map(|capability| (*capability).to_owned())
                    .collect()
            } else {
                Vec::new()
            },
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
            log_config: None,
        },
    };
    Ok(WorkerPlan {
        container: container_name(request.computer),
        volume,
        config,
    })
}

/// The Workspace mount of a Computer, shared by Workers and transfer containers.
pub struct WorkspaceMount {
    /// The per-Computer Workspace volume name, in volume storage modes.
    pub volume: Option<String>,
    /// Host bind mounts (Standalone bind-mount mode only).
    pub binds: Option<Vec<String>>,
    /// Volume mounts (Local and Standalone shared-volume `Subpath` modes).
    pub mounts: Option<Vec<Mount>>,
}

/// Builds the one Workspace mount for a Computer from the storage backend.
pub fn workspace_mounts(
    storage: &StorageBackend,
    computer: &str,
    space_id: Option<&str>,
) -> Result<WorkspaceMount, WorkerError> {
    match storage {
        StorageBackend::PerComputerVolume { volume_prefix } => {
            let volume = volume_name(volume_prefix, space_id, computer);
            if !is_docker_name(&volume) {
                return Err(WorkerError::bad(
                    "the Workspace volume name is not a Docker volume name",
                ));
            }
            let mount = Mount {
                kind: "volume".to_owned(),
                source: volume.clone(),
                target: "/workspace".to_owned(),
                volume_options: None,
                read_only: None,
            };
            Ok(WorkspaceMount {
                volume: Some(volume),
                binds: None,
                mounts: Some(vec![mount]),
            })
        }
        StorageBackend::HostBind { host_data_dir, .. } => {
            let host_path = host_bind_path(host_data_dir, computer, space_id)
                .map_err(|error| WorkerError::bad(error.to_string()))?;
            Ok(WorkspaceMount {
                volume: None,
                binds: Some(vec![format!("{host_path}:/workspace:rw")]),
                mounts: None,
            })
        }
        StorageBackend::SharedVolumeSubpath {
            workspaces_volume,
            spaces_volume,
            ..
        } => {
            let source = match space_id {
                Some(_) => spaces_volume.as_deref().ok_or_else(|| {
                    WorkerError::bad("NEHA_SPACES_VOLUME is not configured for this Workspace")
                })?,
                None => workspaces_volume.as_deref().ok_or_else(|| {
                    WorkerError::bad("NEHA_WORKSPACES_VOLUME is not configured for this Workspace")
                })?,
            };
            if !is_docker_name(source) {
                return Err(WorkerError::bad(
                    "a Workspace volume name is not a Docker volume name",
                ));
            }
            let subpath = volume_subpath_for(computer, space_id)
                .map_err(|error| WorkerError::bad(error.to_string()))?;
            let mount = Mount {
                kind: "volume".to_owned(),
                source: source.to_owned(),
                target: "/workspace".to_owned(),
                volume_options: Some(VolumeOptions {
                    subpath: Some(subpath),
                    no_copy: None,
                }),
                read_only: None,
            };
            Ok(WorkspaceMount {
                volume: None,
                binds: None,
                mounts: Some(vec![mount]),
            })
        }
    }
}

/// The body of `POST /containers/create`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct CreateContainer {
    /// The image reference.
    pub image: String,
    /// The `uid:gid` the container starts as.
    ///
    /// `10001:10001`, except in `auto` egress mode where the startup guard
    /// begins as `0:0` and drops to the Worker user before the daemon serves.
    pub user: String,
    /// The Worker environment entries (`auto` adds the guard request).
    pub env: Vec<String>,
    /// An explicit container entry point, for Supervisor transfer containers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    /// Explicit command arguments, for Supervisor transfer containers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<Vec<String>>,
    /// The directory the Worker starts in.
    pub working_dir: String,
    /// An explicit health check, used to disable a business image's own check
    /// for injected Workers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub healthcheck: Option<Healthcheck>,
    /// The labels that identify the Worker.
    pub labels: BTreeMap<String, String>,
    /// Isolation, resources, and the one mount.
    pub host_config: HostConfig,
}

/// Docker's health-check configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Healthcheck {
    /// The check command; `["NONE"]` disables the image's check.
    pub test: Vec<String>,
}

/// The isolation and resource limits of a Worker.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct HostConfig {
    /// Host bind mounts (Standalone bind-mount mode only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binds: Option<Vec<String>>,
    /// Volume mounts (Local and Standalone shared-volume `Subpath` modes).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mounts: Option<Vec<Mount>>,
    /// The worker cannot write its own root filesystem.
    pub readonly_rootfs: bool,
    /// A private, non-executable, `nosuid`, `nodev` `/tmp`.
    pub tmpfs: BTreeMap<String, String>,
    /// No Linux capability is retained.
    pub cap_drop: Vec<String>,
    /// The capabilities an `auto` Worker's startup guard needs.
    ///
    /// Empty for every other Worker, and omitted from the create body then so
    /// the hardened request stays byte-identical.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cap_add: Vec<String>,
    /// A setuid binary gains no privilege.
    pub security_opt: Vec<String>,
    /// The network the Worker joins.
    pub network_mode: String,
    /// Host name entries containers use to reach the Local bridge.
    #[serde(skip_serializing_if = "Vec::is_empty")]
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
    /// The container log driver, when it differs from the daemon default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_config: Option<LogConfig>,
}

/// A Docker log driver and its options.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct LogConfig {
    /// The log driver name.
    #[serde(rename = "Type")]
    pub kind: String,
    /// Driver options such as the size bound.
    pub config: BTreeMap<String, String>,
}

/// One volume mounted into a Worker.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Mount {
    /// Always `volume`.
    #[serde(rename = "Type")]
    pub kind: String,
    /// The named volume.
    pub source: String,
    /// The fixed mount point inside the Worker.
    pub target: String,
    /// Optional volume options (`Subpath` in shared-volume mode).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume_options: Option<VolumeOptions>,
    /// Whether the mount is read-only (transfer credential volumes are).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

/// Options for mounting a verified subpath of a shared Docker named volume.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct VolumeOptions {
    /// The verified Computer subpath inside the shared volume.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    /// Whether Docker skips copying image content into a newly created volume.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_copy: Option<bool>,
}

/// Docker's restart policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RestartPolicy {
    /// `no`, so stopping a Worker is final.
    pub name: String,
}

/// The body of the Local reset helper's create request.
///
/// The helper is labelled with the Computer and Space it clears so an orphan
/// left by a crash can be removed by that Computer's or Space's cleanup before
/// the Workspace volume is removed. Local mode keeps the Local ownership
/// marker; Standalone mode never carries it, so a shared engine's Local helper
/// can never be mistaken for this deployment's.
#[must_use]
pub fn reset_container_config(
    mode: RuntimeMode,
    computer: &str,
    space_id: Option<&str>,
    image: &str,
    volume: &str,
) -> serde_json::Value {
    reset_config(
        mode,
        computer,
        space_id,
        image,
        volume,
        &["/bin/sh", "-c"],
        &[
            "rm -rf -- /workspace/* /workspace/.[!.]* /workspace/..?* && chown 10001:10001 /workspace",
        ],
    )
}

/// The body of the reset helper when Worker binary injection is enabled.
///
/// The helper no longer runs the business image's shell as root. It runs the
/// trusted Worker binary, whose `--internal-cleanup` empties `/workspace`
/// without following symlinks.
#[must_use]
pub fn cleanup_container_config(
    mode: RuntimeMode,
    computer: &str,
    space_id: Option<&str>,
    worker_bin_image: &str,
    volume: &str,
) -> serde_json::Value {
    reset_config(
        mode,
        computer,
        space_id,
        worker_bin_image,
        volume,
        &[WORKER_BIN_IMAGE_BINARY],
        &[WORKER_BIN_CLEANUP_ARG],
    )
}

fn reset_config(
    mode: RuntimeMode,
    computer: &str,
    space_id: Option<&str>,
    image: &str,
    volume: &str,
    entrypoint: &[&str],
    cmd: &[&str],
) -> serde_json::Value {
    let mut labels = BTreeMap::from([
        (
            RESET_HELPER_LABEL.to_owned(),
            RESET_HELPER_LABEL_VALUE.to_owned(),
        ),
        (RESET_COMPUTER_LABEL.to_owned(), computer.to_owned()),
    ]);
    if let Some(space_id) = space_id {
        labels.insert("neha.space_id".to_owned(), space_id.to_owned());
    }
    if mode == RuntimeMode::Local {
        labels.insert(LOCAL_OWNER_LABEL.to_owned(), LOCAL_OWNER_VALUE.to_owned());
    }
    json!({
        "Image": image,
        "Labels": labels,
        "Entrypoint": entrypoint,
        "Cmd": cmd,
        "User": "0:0",
        "WorkingDir": "/",
        "HostConfig": {
            "Mounts": [{"Type": "volume", "Source": volume, "Target": "/workspace"}],
            "ReadonlyRootfs": true,
            "Tmpfs": {"/tmp": "rw,noexec,nosuid,nodev,size=16m"},
            // Root with every other capability dropped; these three only let
            // the one-shot helper empty and re-own this Workspace mount.
            "CapDrop": ["ALL"],
            "CapAdd": ["DAC_OVERRIDE", "FOWNER", "CHOWN"],
            "SecurityOpt": ["no-new-privileges"],
            "NetworkMode": "none",
        },
    })
}

/// The label filter that lists reset helper containers this Supervisor created
/// for one Computer, or for every Computer of one Space when `computer` is
/// `None`.
///
/// Local mode includes its ownership marker in the filter. Standalone mode
/// lists only by the helper's own labels and skips any Local-owned container
/// the list returns, exactly as Worker cleanup does, so the two deployments can
/// share one Docker engine.
#[must_use]
pub fn reset_helper_filters(
    mode: RuntimeMode,
    computer: Option<&str>,
    space_id: Option<&str>,
) -> serde_json::Value {
    let mut labels = vec![format!("{RESET_HELPER_LABEL}={RESET_HELPER_LABEL_VALUE}")];
    if let Some(computer) = computer {
        labels.push(format!("{RESET_COMPUTER_LABEL}={computer}"));
    }
    if let Some(space_id) = space_id {
        labels.push(format!("neha.space_id={space_id}"));
    }
    if mode == RuntimeMode::Local {
        labels.push(local_owner_label());
    }
    json!({"label": labels})
}

/// The label filter that lists every Worker of one Space.
#[must_use]
pub fn space_worker_filters(mode: RuntimeMode, space_id: &str) -> serde_json::Value {
    match mode {
        RuntimeMode::Local => json!({"label": [
            "neha.worker=1",
            format!("neha.space_id={space_id}"),
            local_owner_label(),
        ]}),
        RuntimeMode::Standalone => json!({"label": [
            "neha.worker=1",
            format!("neha.space_id={space_id}"),
        ]}),
    }
}

/// The label filter that lists every Worker a Local Supervisor created.
#[must_use]
pub fn local_worker_filters() -> serde_json::Value {
    json!({"label": ["neha.worker=1", local_owner_label()]})
}

/// The label filter that lists every Worker this Supervisor mode owns.
///
/// Local mode scopes the list to its ownership marker on the engine. Standalone
/// mode lists every Worker and filters out Local-owned containers locally, so a
/// shared Docker engine never counts another deployment's Workers.
#[must_use]
pub fn worker_filters(mode: RuntimeMode) -> serde_json::Value {
    match mode {
        RuntimeMode::Local => local_worker_filters(),
        RuntimeMode::Standalone => json!({"label": ["neha.worker=1"]}),
    }
}

/// The label filter that lists every Workspace volume of one Space that a Local
/// Supervisor created.
#[must_use]
pub fn space_volume_filters(space_id: &str) -> serde_json::Value {
    json!({"label": [
        "neha.worker=1",
        format!("neha.space_id={space_id}"),
        local_owner_label(),
    ]})
}

/// Validates a `public_host` value via `neha::cluster::validate_public_host`.
///
/// Rejects empty hosts, ASCII control or whitespace characters (including CRLF
/// and trailing newlines), non-ASCII characters (including Unicode digits such
/// as `"٣"`), invalid or out-of-range ports (`1..=65535`), and — when
/// `space_id` is present — enforces SingleOrigin bare-domain match or
/// `<space-address>.<public-base>` confinement with ASCII `[a-z0-9-]` labels.
pub fn validate_public_host(
    value: &str,
    space_id: Option<&str>,
    public_base: Option<&str>,
) -> Result<(), WorkerError> {
    match neha::cluster::validate_public_host(value, space_id, public_base) {
        Ok(()) => Ok(()),
        Err(PublicHostError::Required) => Err(WorkerError::bad("public host is required")),
        Err(PublicHostError::NotAHost) => Err(WorkerError::bad("public host is not a host")),
        Err(PublicHostError::InvalidPort) => Err(WorkerError::bad("public host port is not valid")),
        Err(PublicHostError::LeavesDomain) => {
            Err(WorkerError::bad("public host leaves the deployment domain"))
        }
        Err(PublicHostError::NotASpaceAddress) => {
            Err(WorkerError::bad("public host is not a Space address"))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";
    const SPACE: &str = "01a22339-d491-72c4-96c4-aa076e308e2f";

    fn local_target() -> WorkerTarget {
        WorkerTarget {
            mode: RuntimeMode::Local,
            image: "ghcr.io/suraciii/neha-worker:2026.12.1".to_owned(),
            image_allowlist: WorkerImageAllowlist::default(),
            worker_bin_volume: None,
            storage: StorageBackend::PerComputerVolume {
                volume_prefix: "neha-local-ws".to_owned(),
            },
            network: "neha-local-workers".to_owned(),
            extra_hosts: vec!["host.docker.internal:172.29.0.1".to_owned()],
            space_url: "http://host.docker.internal:8790".to_owned(),
            worker_host: "localhost:7337".to_owned(),
            public_base: None,
            egress_guard: false,
            resources: Resources::default(),
        }
    }

    fn standalone_bind_target(public_host: Option<&str>) -> WorkerTarget {
        WorkerTarget {
            mode: RuntimeMode::Standalone,
            image: "neha-worker:dev".to_owned(),
            image_allowlist: WorkerImageAllowlist::default(),
            worker_bin_volume: None,
            storage: StorageBackend::HostBind {
                host_data_dir: PathBuf::from("/var/lib/neha/data"),
                workspaces_dir: PathBuf::from("/workspaces"),
                spaces_dir: PathBuf::from("/spaces"),
            },
            network: "neha-workers".to_owned(),
            extra_hosts: Vec::new(),
            space_url: "http://space:7337".to_owned(),
            worker_host: public_host.unwrap_or("").to_owned(),
            public_base: public_host.map(str::to_owned),
            egress_guard: false,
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
        let target = local_target();
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        assert_eq!(plan.container, format!("neha-worker-{COMPUTER}"));
        assert_eq!(
            plan.volume.as_deref(),
            Some(format!("neha-local-ws-{COMPUTER}").as_str())
        );
        let config = value(&plan);
        assert_eq!(config["Image"], target.image);
        assert_eq!(config["User"], WORKER_USER);
        assert_eq!(config["WorkingDir"], "/workspace");
        let host = &config["HostConfig"];
        assert_eq!(
            host["Mounts"],
            json!([{"Type": "volume", "Source": plan.volume.as_deref().unwrap(), "Target": "/workspace"}])
        );
        assert_eq!(host["ReadonlyRootfs"], true);
        assert_eq!(host["Tmpfs"]["/tmp"], WORKER_TMPFS_OPTIONS);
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
        assert!(config.get("ExposedPorts").is_none());
        assert!(host.get("PortBindings").is_none());
        assert!(host.get("Binds").is_none());
        assert_eq!(
            config["Labels"],
            json!({
                "neha.computer": COMPUTER,
                "neha.image": target.image,
                "neha.local.supervisor": "1",
                "neha.worker": "1",
            })
        );
        assert!(config.get("Entrypoint").is_none());
        assert!(config.get("Cmd").is_none());
        assert!(config.get("Healthcheck").is_none());
    }

    #[test]
    fn an_injected_worker_runs_the_absolute_binary_without_inheriting_image_configuration() {
        let mut target = local_target();
        target.worker_bin_volume = Some("neha-worker-bin-example".to_owned());
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        let config = value(&plan);
        assert_eq!(config["Image"], target.image);
        assert_eq!(config["Entrypoint"], json!([WORKER_BIN_BINARY]));
        assert_eq!(config["Cmd"], json!([WORKER_RUN_ARG]));
        assert_eq!(config["Healthcheck"], json!({"Test": ["NONE"]}));
        assert_eq!(config["User"], WORKER_USER);
        assert_eq!(config["WorkingDir"], "/workspace");
        let host = &config["HostConfig"];
        let mounts = host["Mounts"].as_array().unwrap();
        assert_eq!(mounts.len(), 2);
        assert_eq!(
            mounts[0],
            json!({
                "Type": "volume",
                "Source": plan.volume.as_deref().unwrap(),
                "Target": "/workspace",
            })
        );
        assert_eq!(
            mounts[1],
            json!({
                "Type": "volume",
                "Source": "neha-worker-bin-example",
                "Target": WORKER_BIN_MOUNT,
                "VolumeOptions": {"NoCopy": true},
                "ReadOnly": true,
            })
        );
        assert_eq!(host["CapDrop"], json!(["ALL"]));
        assert!(host.get("CapAdd").is_none());
    }

    #[test]
    fn an_injected_auto_worker_keeps_guard_privileges_and_environment() {
        let mut target = standalone_bind_target(Some("neha.example.com"));
        target.egress_guard = true;
        target.worker_bin_volume = Some("neha-worker-bin-example".to_owned());
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        let config = value(&plan);
        assert_eq!(config["User"], WORKER_GUARD_USER);
        assert_eq!(
            config["HostConfig"]["CapAdd"],
            json!(WORKER_GUARD_CAPABILITIES)
        );
        assert!(
            config["Env"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1")))
        );
        assert_eq!(config["Entrypoint"], json!([WORKER_BIN_BINARY]));
        assert_eq!(config["Cmd"], json!([WORKER_RUN_ARG]));
    }

    #[test]
    fn standalone_host_bind_mounts_only_the_computer_directory_without_local_marker() {
        let target = standalone_bind_target(Some("neha.example.com"));
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        assert!(plan.volume.is_none());
        let config = value(&plan);
        assert_eq!(config["User"], "10001:10001");
        assert_eq!(
            config["Labels"],
            json!({
                "neha.worker": "1",
                "neha.computer": COMPUTER,
                "neha.image": target.image,
            })
        );
        let host = &config["HostConfig"];
        assert_eq!(
            host["Binds"],
            json!([format!(
                "/var/lib/neha/data/workspaces/{COMPUTER}:/workspace:rw"
            )])
        );
        assert!(host.get("Mounts").is_none());
        assert!(host.get("ExtraHosts").is_none());
        assert_eq!(host["Tmpfs"]["/tmp"], "rw,noexec,nosuid,nodev,size=256m");

        // Hosted Space bind mount namespaces under spaces/<space>/workspaces/<computer>.
        let hosted_ws = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        let mut hosted = request(&hosted_ws);
        hosted.space_id = Some(SPACE);
        hosted.public_host = Some("team-1.neha.example.com");
        let plan = plan_worker(&hosted, &target).unwrap();
        let config = value(&plan);
        assert_eq!(config["Labels"]["neha.space_id"], SPACE);
        assert!(config["Labels"].get(LOCAL_OWNER_LABEL).is_none());
        assert_eq!(
            config["HostConfig"]["Binds"],
            json!([format!(
                "/var/lib/neha/data/spaces/{SPACE}/workspaces/{COMPUTER}:/workspace:rw"
            )])
        );
        assert!(
            config["Env"]
                .as_array()
                .unwrap()
                .contains(&json!("NEHA_WORKER_HOST=team-1.neha.example.com"))
        );
    }

    #[test]
    fn standalone_volume_mode_mounts_only_the_computer_subpath() {
        let mut target = standalone_bind_target(Some("neha.example.com"));
        target.storage = StorageBackend::SharedVolumeSubpath {
            workspaces_volume: Some("neha-workspaces".to_owned()),
            spaces_volume: None,
            workspaces_dir: PathBuf::from("/workspaces"),
            spaces_dir: PathBuf::from("/spaces"),
        };
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        let host = &value(&plan)["HostConfig"];
        assert!(host.get("Binds").is_none());
        assert_eq!(
            host["Mounts"],
            json!([{
                "Type": "volume",
                "Source": "neha-workspaces",
                "Target": "/workspace",
                "VolumeOptions": {"Subpath": COMPUTER},
            }])
        );

        // Hosted Space fails when NEHA_SPACES_VOLUME is unconfigured.
        let hosted_ws = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        let mut hosted = request(&hosted_ws);
        hosted.space_id = Some(SPACE);
        assert!(plan_worker(&hosted, &target).is_err());

        // Hosted Space succeeds when NEHA_SPACES_VOLUME is configured.
        target.storage = StorageBackend::SharedVolumeSubpath {
            workspaces_volume: None,
            spaces_volume: Some("neha-spaces".to_owned()),
            workspaces_dir: PathBuf::from("/workspaces"),
            spaces_dir: PathBuf::from("/spaces"),
        };
        let plan = plan_worker(&hosted, &target).unwrap();
        let host = &value(&plan)["HostConfig"];
        assert!(host.get("Binds").is_none());
        assert_eq!(
            host["Mounts"],
            json!([{
                "Type": "volume",
                "Source": "neha-spaces",
                "Target": "/workspace",
                "VolumeOptions": {"Subpath": format!("{SPACE}/workspaces/{COMPUTER}")},
            }])
        );
        // Flat workspace fails when NEHA_WORKSPACES_VOLUME is unconfigured.
        assert!(plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).is_err());
    }

    /// An `auto` Worker starts as root with only the guard's capabilities so
    /// its daemon can install the netns egress policy; the daemon itself
    /// drops back to the image's user before it serves. Every other mode
    /// keeps the hardened non-root container.
    #[test]
    fn an_auto_egress_worker_carries_the_startup_guard_configuration() {
        let mut target = standalone_bind_target(Some("neha.example.com"));
        target.egress_guard = true;
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        let config = value(&plan);
        assert_eq!(config["User"], WORKER_GUARD_USER);
        assert_eq!(
            config["HostConfig"]["CapAdd"],
            json!(WORKER_GUARD_CAPABILITIES)
        );
        assert_eq!(config["HostConfig"]["CapDrop"], json!(["ALL"]));
        assert_eq!(
            config["HostConfig"]["SecurityOpt"],
            json!(["no-new-privileges"])
        );
        assert_eq!(config["HostConfig"]["ReadonlyRootfs"], true);
        let environment = config["Env"].as_array().unwrap();
        assert!(
            environment.contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1"))),
            "the Worker is not asked for its guard: {environment:?}"
        );
        assert!(
            environment.contains(&json!("NEHA_WORKER_SPACE_URL=http://space:7337")),
            "the guard needs the Space URL: {environment:?}"
        );

        // The default Standalone plan is unchanged: non-root, no capability.
        let hardened = value(
            &plan_worker(
                &request(&format!("workspaces/{COMPUTER}")),
                &standalone_bind_target(Some("neha.example.com")),
            )
            .unwrap(),
        );
        assert_eq!(hardened["User"], WORKER_USER);
        assert!(hardened["HostConfig"].get("CapAdd").is_none());
        assert!(
            !hardened["Env"]
                .as_array()
                .unwrap()
                .contains(&json!(format!("{WORKER_EGRESS_GUARD_ENV}=1"))),
            "a Worker without the guard must not ask for it"
        );
    }

    #[test]
    fn a_worker_presents_the_bridge_credentials_and_host() {
        let plan =
            plan_worker(&request(&format!("workspaces/{COMPUTER}")), &local_target()).unwrap();
        let env = value(&plan)["Env"].clone();
        assert_eq!(
            env,
            json!([
                "NEHA_WORKER_SPACE_URL=http://host.docker.internal:8790",
                "NEHA_WORKER_HOST=localhost:7337",
                format!("NEHA_WORKER_COMPUTER={COMPUTER}"),
                "NEHA_WORKER_TOKEN=computer-token",
                "NEHA_WORKER_WORKING_DIR=/workspace",
            ])
        );
    }

    #[test]
    fn a_worker_forwards_a_configured_orphan_disconnect_window() {
        let mut target = local_target();
        let default_plan =
            plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        let default_env = value(&default_plan)["Env"].as_array().unwrap().clone();
        assert!(
            !default_env
                .iter()
                .any(|entry| entry.as_str().is_some_and(|text| {
                    text.starts_with(&format!("{WORKER_ORPHAN_DISCONNECT_ENV}="))
                })),
            "a default Supervisor must not forward the orphan window: {default_env:?}"
        );

        target.resources.orphan_disconnect_seconds = Some(900);
        let plan = plan_worker(&request(&format!("workspaces/{COMPUTER}")), &target).unwrap();
        let env = value(&plan)["Env"].as_array().unwrap().clone();
        assert!(
            env.contains(&json!(format!("{WORKER_ORPHAN_DISCONNECT_ENV}=900"))),
            "the configured orphan window is missing: {env:?}"
        );
    }

    #[test]
    fn the_image_precedence_is_request_then_supervisor_default() {
        let workspace = format!("workspaces/{COMPUTER}");
        let mut with_image = request(&workspace);
        with_image.image = Some(" neha-worker:dev ");
        let mut target = local_target();
        target.image_allowlist = "neha-worker:".parse().unwrap();
        let plan = plan_worker(&with_image, &target).unwrap();
        assert_eq!(value(&plan)["Image"], "neha-worker:dev");

        let workspace = format!("workspaces/{COMPUTER}");
        let mut blank = request(&workspace);
        blank.image = Some("  ");
        assert!(plan_worker(&blank, &target).is_err());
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
                plan_worker(&request(&workspace), &local_target()).is_err(),
                "{workspace} must be refused"
            );
        }

        let hosted_workspace = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        let mut hosted = request(&hosted_workspace);
        hosted.space_id = Some(SPACE);
        let plan = plan_worker(&hosted, &local_target()).unwrap();
        assert_eq!(
            plan.volume.as_deref(),
            Some(format!("neha-local-ws-{SPACE}-{COMPUTER}").as_str())
        );
        assert_eq!(
            value(&plan)["Labels"],
            json!({
                "neha.computer": COMPUTER,
                "neha.image": local_target().image,
                "neha.local.supervisor": "1",
                "neha.space_id": SPACE,
                "neha.worker": "1"
            })
        );

        let wrong_workspace = format!("spaces/{COMPUTER}/workspaces/{COMPUTER}");
        let mut wrong_space = hosted;
        wrong_space.workspace = &wrong_workspace;
        assert!(plan_worker(&wrong_space, &local_target()).is_err());
    }

    #[test]
    fn identifiers_are_canonical_lowercase_uuids() {
        assert!(valid_identifier(COMPUTER));
        assert!(!valid_identifier(&COMPUTER.to_uppercase()));
        assert!(!valid_identifier(&format!("{COMPUTER}\n")));
        assert!(!valid_identifier("01a22339d49172c496c4aa076e308e2e"));
        assert!(!valid_identifier(""));
    }

    #[test]
    fn public_host_enforces_single_origin_subdomains_ascii_ports_and_rejects_control_chars() {
        let workspace = format!("workspaces/{COMPUTER}");
        for host in [
            "localhost",
            "neha.example.com:8443",
            "neha-abc.localhost:7337",
        ] {
            let mut req = request(&workspace);
            req.public_host = Some(host);
            assert!(plan_worker(&req, &local_target()).is_ok(), "{host}");
        }
        // A Local Space sends its UUID `space_id` and generated `.localhost`
        // browser authority as `public_host`. Local mode ignores `public_host`
        // when setting `NEHA_WORKER_HOST` (always using the registered
        // loopback host) while confining hosted `public_host` values to the
        // `localhost` loopback base so off-machine domains remain refused.
        let local_space_ws = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        let mut local_hosted = request(&local_space_ws);
        local_hosted.space_id = Some(SPACE);
        local_hosted.public_host = Some("neha-4b62d9ce7d98c7fc.localhost:7337");
        let mut local_registered = local_target();
        local_registered.worker_host = "neha-4b62d9ce7d98c7fc.localhost:7337".to_owned();
        local_registered.public_base = Some("localhost".to_owned());
        let local_plan = plan_worker(&local_hosted, &local_registered).unwrap();
        assert!(
            value(&local_plan)["Env"]
                .as_array()
                .unwrap()
                .contains(&json!(
                    "NEHA_WORKER_HOST=neha-4b62d9ce7d98c7fc.localhost:7337"
                ))
        );
        for bad_local in [
            "",
            "evil.example",
            "ab.localhost:7337",
            "neha-abc.localhost:0",
            "neha-abc.localhost\r\nX-Injected: 1",
            "neha-abc.localhost/path",
        ] {
            let mut req = request(&local_space_ws);
            req.space_id = Some(SPACE);
            req.public_host = Some(bad_local);
            assert!(
                plan_worker(&req, &local_registered).is_err(),
                "{bad_local:?} must still be refused in Local mode"
            );
        }
        for host in [
            "",
            "a/b",
            "a b",
            "localhost:0",
            "localhost:65536",
            "localhost:not-a-port",
            "localhost:٣",
            "localhost:80\n",
            "localhost\r\nX-Injected: 1",
            "localhost\t",
            "localhost\0",
            ":8080",
            "localhost:",
            "localhost:80:90",
        ] {
            let mut req = request(&workspace);
            req.public_host = Some(host);
            assert!(
                plan_worker(&req, &local_target()).is_err(),
                "{host:?} must be refused"
            );
        }

        // Standalone hosted Space domain confinement (SingleOrigin + subdomains).
        let target = standalone_bind_target(Some("neha.example.com:443"));
        let hosted_ws = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
        for good in [
            "neha.example.com",
            "neha.example.com:443",
            "team-1.neha.example.com",
            "team-1.neha.example.com:8443",
            "abc.neha.example.com",
            "Team-1.neha.example.com",
        ] {
            let mut req = request(&hosted_ws);
            req.space_id = Some(SPACE);
            req.public_host = Some(good);
            let plan = plan_worker(&req, &target).expect(good);
            assert!(
                value(&plan)["Env"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("NEHA_WORKER_HOST={good}"))),
                "NEHA_WORKER_HOST should carry {good}"
            );
        }
        for bad in [
            "other.example.com",
            "neha.example.com.evil",
            "bad_address.neha.example.com",
            "a.neha.example.com",
            "ab.neha.example.com",
            "team--1.neha.example.com",
            "-team.neha.example.com",
            "team-.neha.example.com",
            "a.b.neha.example.com",
            "team-1.neha.example.com:٣",
            "team-1.neha.example.com\n",
            "neha.example.com\r\nHost: evil.example",
            "tëam.neha.example.com",
        ] {
            let mut req = request(&hosted_ws);
            req.space_id = Some(SPACE);
            req.public_host = Some(bad);
            assert!(
                plan_worker(&req, &target).is_err(),
                "{bad:?} must be refused"
            );
        }
    }

    #[test]
    fn the_shared_fixture_states_the_public_host_contract() {
        let fixture: Value = serde_json::from_str(neha::cluster::SUPERVISOR_CONTRACT_FIXTURE)
            .expect("the Supervisor contract fixture is JSON");
        for case in fixture["public_host"]
            .as_array()
            .expect("public_host cases")
        {
            let value = case["value"].as_str().expect("a case value");
            let result = validate_public_host(
                value,
                case["space_id"].as_str(),
                case["public_base"].as_str(),
            );
            let Some(error) = case.get("error").and_then(Value::as_str) else {
                assert!(result.is_ok(), "{case}");
                continue;
            };
            let message = match error {
                "required" => "public host is required",
                "not_a_host" => "public host is not a host",
                "invalid_port" => "public host port is not valid",
                "leaves_domain" => "public host leaves the deployment domain",
                "not_a_space_address" => "public host is not a Space address",
                other => panic!("unknown fixture error {other}"),
            };
            assert_eq!(
                result.expect_err(&case.to_string()).to_string(),
                message,
                "{case}"
            );
        }
    }

    #[test]
    fn a_reset_helper_only_mounts_the_workspace() {
        let config = reset_container_config(
            RuntimeMode::Local,
            COMPUTER,
            None,
            "neha-worker:dev",
            "neha-local-ws-example",
        );
        assert_eq!(
            config["Labels"],
            json!({
                RESET_HELPER_LABEL: RESET_HELPER_LABEL_VALUE,
                RESET_COMPUTER_LABEL: COMPUTER,
                LOCAL_OWNER_LABEL: LOCAL_OWNER_VALUE,
            })
        );
        assert_eq!(config["Entrypoint"], json!(["/bin/sh", "-c"]));
        assert_eq!(config["User"], "0:0");
        assert_eq!(
            config["HostConfig"]["Mounts"],
            json!([{"Type": "volume", "Source": "neha-local-ws-example", "Target": "/workspace"}])
        );
        assert_eq!(
            config["HostConfig"]["Tmpfs"]["/tmp"],
            "rw,noexec,nosuid,nodev,size=16m"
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
    fn a_space_reset_helper_names_its_space_and_a_standalone_helper_is_not_local() {
        let config = reset_container_config(
            RuntimeMode::Standalone,
            COMPUTER,
            Some(SPACE),
            "neha-worker:dev",
            "neha-local-ws-example",
        );
        assert_eq!(
            config["Labels"],
            json!({
                RESET_HELPER_LABEL: RESET_HELPER_LABEL_VALUE,
                RESET_COMPUTER_LABEL: COMPUTER,
                "neha.space_id": SPACE,
            })
        );
    }

    #[test]
    fn reset_helper_filters_scope_to_the_computer_or_space_and_mode() {
        assert_eq!(
            reset_helper_filters(RuntimeMode::Local, Some(COMPUTER), None),
            json!({"label": [
                RESET_HELPER_LABEL.to_owned() + "=1",
                format!("{RESET_COMPUTER_LABEL}={COMPUTER}"),
                local_owner_label(),
            ]})
        );
        assert_eq!(
            reset_helper_filters(RuntimeMode::Standalone, None, Some(SPACE)),
            json!({"label": [
                RESET_HELPER_LABEL.to_owned() + "=1",
                format!("neha.space_id={SPACE}"),
            ]})
        );
    }

    #[test]
    fn the_space_filter_names_the_worker_label_and_space() {
        assert_eq!(
            space_worker_filters(RuntimeMode::Local, SPACE),
            json!({"label": [
                "neha.worker=1",
                format!("neha.space_id={SPACE}"),
                "neha.local.supervisor=1",
            ]})
        );
        assert_eq!(
            space_worker_filters(RuntimeMode::Standalone, SPACE),
            json!({"label": [
                "neha.worker=1",
                format!("neha.space_id={SPACE}"),
            ]})
        );
    }

    #[test]
    fn the_local_filters_name_only_this_supervisors_resources() {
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
