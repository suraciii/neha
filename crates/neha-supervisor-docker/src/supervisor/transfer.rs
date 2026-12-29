//! Docker-backed Workspace archive and restore transfers.
//!
//! The HTTP contract is the same as the container Supervisor's. A transfer
//! runs one short-lived Worker container with the Computer's Workspace mount
//! and a read-only credential volume at `/run/neha-xfer`; the credentials are
//! written by a never-started staging container because Docker refuses
//! `put_archive` into a read-only root filesystem. The result of an archive is
//! read from the container's engine logs, because a Docker container's
//! `/dev/termination-log` disappears with its `/dev` tmpfs at exit.
//!
//! The Supervisor keeps transfer generations in memory, like its reset state.
//! After a restart the Space's retry protocol deletes any residual Workspace
//! and runs a fresh transfer; orphaned containers and credential volumes are
//! swept by their labels at startup and before a lifecycle operation.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use neha::cluster::transfer::{
    ArchiveMetadata, ArchiveRequest, ArchiveStatusResponse, RestoreRequest, RestoreStatusResponse,
    TransferState, encode_archive_parts, encode_transfer_headers, normalize_sha256,
    parse_archive_metadata, validate_transfer_url,
};
use neha::cluster::{ResetState, expected_workspace, validate_worker_image};
use neha::id::Id;
use neha::worker_bin::LEGACY;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Settings, Supervisor};
use crate::config::{RuntimeMode, StorageBackend};
use crate::docker::{DockerRequest, ImageReference, encode_component, encode_query};
use crate::error::Error;
use crate::worker::{
    CreateContainer, HostConfig, LOCAL_OWNER_LABEL, LOCAL_OWNER_VALUE, LogConfig, Mount,
    RestartPolicy, WORKER_TMPFS_OPTIONS, WORKER_USER, WorkspaceMount, workspace_mounts,
};
use crate::worker_bin::{WORKER_BIN_BINARY, WORKER_BIN_MOUNT};
use crate::workspace;

/// The positive marker every transfer container, staging container, and
/// credential volume carries. Worker listings never match it.
const TRANSFER_LABEL: &str = "neha.transfer";
/// The value of [`TRANSFER_LABEL`].
const TRANSFER_LABEL_VALUE: &str = "1";
/// The transfer direction (`archive` or `restore`).
const TRANSFER_KIND_LABEL: &str = "neha.transfer.kind";
/// The Computer a transfer belongs to.
const TRANSFER_COMPUTER_LABEL: &str = "neha.computer_id";
/// The accepted generation of a transfer.
const TRANSFER_GENERATION_LABEL: &str = "neha.transfer.generation";
/// A random token proving a credential volume is the one this process created.
const TRANSFER_TOKEN_LABEL: &str = "neha.transfer.token";
/// The directory credentials are mounted at inside the transfer container.
const XFER_DIR_ENV: &str = "NEHA_XFER_DIR";
/// The directory credentials are mounted at inside the transfer container.
const XFER_DIR: &str = "/run/neha-xfer";
/// Asks the Worker to print its archive metadata as one JSON stdout line.
const XFER_RESULT_ENV: &str = "NEHA_XFER_RESULT";
/// The value that selects the stdout result channel.
const XFER_RESULT_STDOUT: &str = "stdout";
/// The expected archive digest for a restore.
const XFER_SHA256_ENV: &str = "NEHA_XFER_SHA256";
/// The archive-pack subcommand.
const ARCHIVE_PACK_ARG: &str = "--internal-archive-pack";
/// The archive-unpack subcommand.
const ARCHIVE_UNPACK_ARG: &str = "--internal-archive-unpack";

/// Upper bound on one archive transfer's continuous runtime, matching the
/// container Supervisor's Job deadline.
const ARCHIVE_DEADLINE: Duration = Duration::from_secs(1800);
/// Upper bound on one restore's continuous runtime.
const RESTORE_DEADLINE: Duration = Duration::from_secs(300);
/// How often a running transfer container is inspected.
const TRANSFER_POLL: Duration = Duration::from_millis(250);
/// The directory the staging container mounts the credential volume at.
const STAGING_DIR: &str = "/staging";
/// The credential files' mode and ownership inside the volume.
const CREDENTIAL_MODE: u32 = 0o400;
const CREDENTIAL_UID: u64 = 10001;
const CREDENTIAL_GID: u64 = 10001;

/// Which transfer a container performs.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum TransferKind {
    /// Compress the Workspace and upload the archive.
    Archive,
    /// Download the archive and unpack it into the Workspace.
    Restore,
}

impl TransferKind {
    /// The wire spelling of the kind.
    #[must_use]
    const fn as_str(self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::Restore => "restore",
        }
    }

    /// The Worker argument that runs this transfer.
    #[must_use]
    const fn worker_arg(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_PACK_ARG,
            Self::Restore => ARCHIVE_UNPACK_ARG,
        }
    }

    /// The active deadline for this transfer.
    #[must_use]
    const fn deadline(self) -> Duration {
        match self {
            Self::Archive => ARCHIVE_DEADLINE,
            Self::Restore => RESTORE_DEADLINE,
        }
    }
}

/// Everything one accepted transfer needs, shared by submission and the wait.
struct TransferSpec {
    kind: TransferKind,
    computer: String,
    space_id: Option<String>,
    generation: u64,
    token: u64,
    image: String,
    workspace: WorkspaceMount,
    sha256: Option<String>,
    url: String,
    headers: String,
    manifest: Option<Vec<u8>>,
}

/// Identifies the background watcher of one accepted transfer.
struct TransferTask {
    kind: TransferKind,
    computer: String,
    space_id: Option<String>,
    generation: u64,
    token: u64,
    container: String,
    volume: String,
}

impl TransferTask {
    fn new(spec: &TransferSpec, container: String, volume: String) -> Self {
        Self {
            kind: spec.kind,
            computer: spec.computer.clone(),
            space_id: spec.space_id.clone(),
            generation: spec.generation,
            token: spec.token,
            container,
            volume,
        }
    }
}

/// What this process knows about one Computer's latest transfer of one kind.
#[derive(Clone, Debug)]
struct TransferRecord {
    generation: u64,
    state: TransferState,
    sha256: Option<String>,
    bytes: Option<u64>,
    parts: Option<u32>,
    cancelled: bool,
    container: Option<String>,
    volume: Option<String>,
    token: u64,
}

impl TransferRecord {
    fn new(task: &TransferTask) -> Self {
        Self {
            generation: task.generation,
            state: TransferState::Running,
            sha256: None,
            bytes: None,
            parts: None,
            cancelled: false,
            container: Some(task.container.clone()),
            volume: Some(task.volume.clone()),
            token: task.token,
        }
    }
}

type TransferKey = (Option<String>, String);

/// The in-memory archive and restore generations of every Computer.
#[derive(Default)]
pub(super) struct TransferTable {
    archive: HashMap<TransferKey, TransferRecord>,
    restore: HashMap<TransferKey, TransferRecord>,
}

impl TransferTable {
    fn map(&self, kind: TransferKind) -> &HashMap<TransferKey, TransferRecord> {
        match kind {
            TransferKind::Archive => &self.archive,
            TransferKind::Restore => &self.restore,
        }
    }

    fn map_mut(&mut self, kind: TransferKind) -> &mut HashMap<TransferKey, TransferRecord> {
        match kind {
            TransferKind::Archive => &mut self.archive,
            TransferKind::Restore => &mut self.restore,
        }
    }
}

fn key(computer: &str, space_id: Option<&str>) -> TransferKey {
    (space_id.map(str::to_owned), computer.to_owned())
}

fn transfer_labels(
    mode: RuntimeMode,
    kind: TransferKind,
    computer: &str,
    space_id: Option<&str>,
    generation: u64,
) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::from([
        (TRANSFER_LABEL.to_owned(), TRANSFER_LABEL_VALUE.to_owned()),
        (TRANSFER_KIND_LABEL.to_owned(), kind.as_str().to_owned()),
        (TRANSFER_COMPUTER_LABEL.to_owned(), computer.to_owned()),
        (TRANSFER_GENERATION_LABEL.to_owned(), generation.to_string()),
    ]);
    if let Some(space_id) = space_id {
        labels.insert("neha.space_id".to_owned(), space_id.to_owned());
    }
    if mode == RuntimeMode::Local {
        labels.insert(LOCAL_OWNER_LABEL.to_owned(), LOCAL_OWNER_VALUE.to_owned());
    }
    labels
}

/// The exact label filter for transfer containers and credential volumes.
fn transfer_filters(mode: RuntimeMode, computer: Option<&str>, space_id: Option<&str>) -> Value {
    let mut labels = vec![format!("{TRANSFER_LABEL}={TRANSFER_LABEL_VALUE}")];
    if let Some(computer) = computer {
        labels.push(format!("{TRANSFER_COMPUTER_LABEL}={computer}"));
    }
    if let Some(space_id) = space_id {
        labels.push(format!("neha.space_id={space_id}"));
    }
    if mode == RuntimeMode::Local {
        labels.push(crate::worker::local_owner_label());
    }
    json!({"label": labels})
}

fn owner_skips(
    mode: RuntimeMode,
    computer: Option<&str>,
    space_id: Option<&str>,
    labels: Option<&Value>,
) -> bool {
    let label = |name: &str| {
        labels
            .and_then(|labels| labels.get(name))
            .and_then(Value::as_str)
    };
    if mode == RuntimeMode::Standalone && label(LOCAL_OWNER_LABEL).is_some() {
        return true;
    }
    // A computer-scoped request without a Space never owns a hosted Space's
    // transfer, exactly as reset helper cleanup never does.
    space_id.is_none() && computer.is_some() && label("neha.space_id").is_some()
}

fn owned_transfer(mode: RuntimeMode, labels: Option<&Value>) -> bool {
    let label = |name: &str| {
        labels
            .and_then(|labels| labels.get(name))
            .and_then(Value::as_str)
    };
    if label(TRANSFER_LABEL) != Some(TRANSFER_LABEL_VALUE) {
        return false;
    }
    match mode {
        RuntimeMode::Local => label(LOCAL_OWNER_LABEL) == Some(LOCAL_OWNER_VALUE),
        RuntimeMode::Standalone => label(LOCAL_OWNER_LABEL).is_none(),
    }
}

fn container_config(
    spec: &TransferSpec,
    settings: &Settings,
    labels: BTreeMap<String, String>,
    secrets: &str,
) -> CreateContainer {
    let mut mounts = spec.workspace.mounts.clone().unwrap_or_default();
    // An archive only reads the Workspace; a restore is the one direction
    // allowed to write it.
    if spec.kind == TransferKind::Archive {
        for mount in &mut mounts {
            mount.read_only = Some(true);
        }
    }
    mounts.push(Mount {
        kind: "volume".to_owned(),
        source: secrets.to_owned(),
        target: XFER_DIR.to_owned(),
        volume_options: None,
        read_only: Some(true),
    });
    if let Some(worker_bin) = &settings.worker_bin {
        mounts.push(Mount {
            kind: "volume".to_owned(),
            source: worker_bin.volume.clone(),
            target: WORKER_BIN_MOUNT.to_owned(),
            volume_options: Some(crate::worker::VolumeOptions {
                subpath: None,
                no_copy: Some(true),
            }),
            read_only: Some(true),
        });
    }
    let mut env = vec![format!("{XFER_DIR_ENV}={XFER_DIR}")];
    match spec.kind {
        TransferKind::Archive => env.push(format!("{XFER_RESULT_ENV}={XFER_RESULT_STDOUT}")),
        TransferKind::Restore => {
            env.push(format!(
                "{XFER_SHA256_ENV}={}",
                spec.sha256.as_deref().unwrap_or_default()
            ));
        }
    }
    CreateContainer {
        image: spec.image.to_owned(),
        user: WORKER_USER.to_owned(),
        env,
        entrypoint: Some(vec![if settings.worker_bin.is_some() {
            WORKER_BIN_BINARY.to_owned()
        } else {
            LEGACY.to_owned()
        }]),
        cmd: Some(vec![spec.kind.worker_arg().to_owned()]),
        working_dir: "/workspace".to_owned(),
        healthcheck: None,
        labels,
        host_config: HostConfig {
            binds: spec.workspace.binds.clone().map(|binds| {
                binds
                    .into_iter()
                    .map(|bind| {
                        if spec.kind == TransferKind::Archive {
                            bind.strip_suffix(":rw")
                                .map_or(bind.clone(), |prefix| format!("{prefix}:ro"))
                        } else {
                            bind
                        }
                    })
                    .collect()
            }),
            mounts: Some(mounts),
            readonly_rootfs: true,
            tmpfs: BTreeMap::from([("/tmp".to_owned(), WORKER_TMPFS_OPTIONS.to_owned())]),
            cap_drop: vec!["ALL".to_owned()],
            cap_add: Vec::new(),
            security_opt: vec!["no-new-privileges".to_owned()],
            network_mode: settings.network.clone(),
            extra_hosts: settings.extra_hosts.clone(),
            memory: settings.resources.memory_bytes,
            nano_cpus: settings.resources.nano_cpus,
            pids_limit: settings.resources.pids_limit,
            shm_size: settings.resources.shm_bytes,
            init: true,
            restart_policy: RestartPolicy {
                name: "no".to_owned(),
            },
            log_config: Some(LogConfig {
                kind: "local".to_owned(),
                config: BTreeMap::from([
                    ("max-size".to_owned(), "256k".to_owned()),
                    ("max-file".to_owned(), "1".to_owned()),
                    ("compress".to_owned(), "false".to_owned()),
                ]),
            }),
        },
    }
}

/// The never-started container used only to `put_archive` into the credential
/// volume. Docker confirms it does not run, so its writable root filesystem is
/// what makes the volume writable through the archive endpoint; its network is
/// off and it has no Workspace mount.
fn staging_config(image: &str, labels: &BTreeMap<String, String>, secrets: &str) -> Value {
    json!({
        "Image": image,
        "User": WORKER_USER,
        "Labels": labels,
        "HostConfig": {
            "Mounts": [{
                "Type": "volume",
                "Source": secrets,
                "Target": STAGING_DIR,
            }],
            "NetworkMode": "none",
            "CapDrop": ["ALL"],
            "SecurityOpt": ["no-new-privileges"],
        },
    })
}

/// Builds the tar carrying the credential files with `0400 10001:10001`, so
/// the non-root transfer container can read but not change them.
fn credentials_tar(files: &[(&str, &[u8])]) -> Result<Vec<u8>, Error> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(CREDENTIAL_MODE);
        header.set_uid(CREDENTIAL_UID);
        header.set_gid(CREDENTIAL_GID);
        header.set_mtime(0);
        header.set_size(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        header.set_cksum();
        builder
            .append_data(&mut header, *name, *bytes)
            .map_err(|error| Error::Internal(format!("cannot build the transfer tar: {error}")))?;
    }
    builder
        .into_inner()
        .map_err(|error| Error::Internal(format!("cannot finish the transfer tar: {error}")))
}

/// Finds the one stdout line carrying the archive metadata.
///
/// The Worker prints the same JSON the Kubernetes termination log carries only
/// when `NEHA_XFER_RESULT=stdout` is set. No other log content is interpreted
/// or reported.
fn parse_archive_result(stdout: &[u8]) -> Option<ArchiveMetadata> {
    let text = std::str::from_utf8(stdout).ok()?;
    text.lines()
        .rev()
        .find_map(|line| parse_archive_metadata(Some(line.trim())))
}

fn credential_files(spec: &TransferSpec) -> Vec<(&'static str, &[u8])> {
    let mut files = vec![
        ("url", spec.url.as_bytes()),
        ("headers", spec.headers.as_bytes()),
    ];
    if let Some(manifest) = spec.manifest.as_deref() {
        files.push(("parts.json", manifest));
    }
    files
}

impl Supervisor {
    /// Returns the public base used to validate `public_host` on transfers.
    #[must_use]
    pub fn public_base(&self) -> Option<&str> {
        match self.settings.mode {
            RuntimeMode::Local => Some("localhost"),
            RuntimeMode::Standalone => self.settings.public_host.as_deref(),
        }
    }

    fn transfer_record(
        &self,
        kind: TransferKind,
        computer: &str,
        space_id: Option<&str>,
    ) -> Option<TransferRecord> {
        self.transfers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .map(kind)
            .get(&key(computer, space_id))
            .cloned()
    }

    fn insert_transfer_record(&self, task: &TransferTask) {
        self.transfers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .map_mut(task.kind)
            .insert(
                key(&task.computer, task.space_id.as_deref()),
                TransferRecord::new(task),
            );
    }

    /// Rejects start and reset while a transfer owns the Workspace or a failed
    /// restore still needs the Space's explicit delete.
    pub(super) async fn ensure_transfer_allows_lifecycle(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        // The caller holds the Computer lock. A failed restore always needs
        // deletion, but a failed archive can safely reuse its source after
        // any leftover transfer mounts have been removed.
        let key = key(computer, space_id);
        {
            let table = self
                .transfers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let archive = table.archive.get(&key);
            let restore = table.restore.get(&key);
            if [archive, restore]
                .into_iter()
                .flatten()
                .any(|record| record.state == TransferState::Running)
            {
                return Err(Error::Conflict(
                    "a Workspace transfer is still running for this Worker".to_owned(),
                ));
            }
            if restore.is_some_and(|record| record.state == TransferState::Failed) {
                return Err(Error::Conflict(
                    "the last restore failed; delete and restore again".to_owned(),
                ));
            }
            if !archive.is_some_and(|record| record.container.is_some() || record.volume.is_some())
            {
                return Ok(());
            }
        }
        self.sweep_transfers(Some(computer), space_id).await?;
        let mut table = self
            .transfers
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(record) = table.archive.get_mut(&key) {
            record.container = None;
            record.volume = None;
        }
        Ok(())
    }

    fn next_transfer_token(&self) -> u64 {
        self.transfer_tokens.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn check_generation_and_workspace(
        &self,
        computer: &str,
        space_id: Option<&str>,
        workspace: &str,
        generation: u64,
    ) -> Result<(), Error> {
        if generation == 0 {
            return Err(Error::BadRequest(
                "generation must be greater than zero".to_owned(),
            ));
        }
        if workspace != expected_workspace(computer, space_id) {
            return Err(Error::BadRequest(
                "workspace does not match the Computer".to_owned(),
            ));
        }
        Ok(())
    }

    async fn ensure_worker_idle(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        if let Some(info) = self.find_worker_info(computer, space_id).await?
            && super::worker_running(&info)
        {
            return Err(Error::Conflict(
                "stop the Worker before transferring its Workspace".to_owned(),
            ));
        }
        let (reset, _) = self.reset_snapshot(computer, space_id)?;
        if matches!(reset, ResetState::Running | ResetState::Failed) {
            return Err(Error::Conflict(
                "a reset has not completed for this Worker".to_owned(),
            ));
        }
        Ok(())
    }

    async fn workspace_exists(
        &self,
        computer: &str,
        space_id: Option<&str>,
        mounts: &WorkspaceMount,
    ) -> Result<bool, Error> {
        match &self.settings.storage {
            StorageBackend::PerComputerVolume { .. } => {
                let Some(volume) = mounts.volume.as_deref() else {
                    return Err(Error::Internal(
                        "the Workspace plan carried no volume".to_owned(),
                    ));
                };
                match self.volume_state(volume, computer, space_id).await? {
                    super::VolumeState::Owned => Ok(true),
                    super::VolumeState::Absent => Ok(false),
                    super::VolumeState::Foreign => Err(super::foreign_volume(volume)),
                }
            }
            StorageBackend::HostBind {
                workspaces_dir,
                spaces_dir,
                ..
            }
            | StorageBackend::SharedVolumeSubpath {
                workspaces_dir,
                spaces_dir,
                ..
            } => workspace::workspace_exists(
                workspaces_dir,
                spaces_dir,
                &expected_workspace(computer, space_id),
                space_id,
                computer,
            ),
        }
    }

    /// Resolves the image a transfer runs, never handing credentials to an
    /// unverified image reference.
    async fn resolve_transfer_image(&self, image: &str) -> Result<String, Error> {
        if self.settings.pull_missing {
            return match self.resolve_image_id(image).await? {
                super::LocalImage::Present(image_id) => Ok(image_id),
                super::LocalImage::Unreadable(error) => Err(error),
            };
        }
        let reference =
            ImageReference::parse(image).map_err(|error| Error::BadRequest(error.to_string()))?;
        match super::inspect_image(self.docker.as_ref(), &reference).await? {
            Some(image_id) => Ok(image_id),
            None => Err(Error::Docker(format!(
                "the Worker image {image:?} is not available; pull it before transferring"
            ))),
        }
    }

    /// Sweeps transfer containers and credential volumes matching the exact
    /// labels of this Supervisor mode and Computer/Space.
    async fn sweep_transfers(
        &self,
        computer: Option<&str>,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let filters = transfer_filters(self.settings.mode, computer, space_id);
        let query = serde_json::to_string(&filters).map_err(|error| {
            Error::Internal(format!("the transfer filter is not JSON: {error}"))
        })?;
        let path = format!("/containers/json?all=1&filters={}", encode_query(&query));
        let list = self.docker.call(DockerRequest::get(path)).await?;
        for container in list.as_array().into_iter().flatten() {
            if !owned_transfer(self.settings.mode, container.get("Labels")) {
                continue;
            }
            if owner_skips(
                self.settings.mode,
                computer,
                space_id,
                container.get("Labels"),
            ) {
                continue;
            }
            let Some(id) = container
                .get("Id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                return Err(Error::Docker(
                    "Docker returned no transfer container id".to_owned(),
                ));
            };
            self.remove_container(id).await?;
        }
        let path = format!("/volumes?filters={}", encode_query(&query));
        let list = self.docker.call(DockerRequest::get(path)).await?;
        let Some(volumes) = list.get("Volumes").and_then(Value::as_array) else {
            return Err(Error::Docker(
                "Docker returned no transfer volume list".to_owned(),
            ));
        };
        for volume in volumes {
            if !owned_transfer(self.settings.mode, volume.get("Labels")) {
                continue;
            }
            if owner_skips(self.settings.mode, computer, space_id, volume.get("Labels")) {
                continue;
            }
            let Some(name) = volume
                .get("Name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
            else {
                return Err(Error::Docker(
                    "Docker returned no transfer volume name".to_owned(),
                ));
            };
            self.remove_volume(name).await?;
        }
        Ok(())
    }

    /// Removes every transfer artifact left by a previous process.
    pub async fn recover_transfers(&self) {
        if let Err(error) = self.sweep_transfers(None, None).await {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer.recovery_failed",
                error_message = %error,
                "transfer artifacts from a previous process could not be fully removed"
            );
        }
    }

    fn forget_transfers(&self, computer: Option<&str>, space_id: Option<&str>) {
        let mut table = self
            .transfers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for kind in [TransferKind::Archive, TransferKind::Restore] {
            let map = table.map_mut(kind);
            map.retain(|(record_space, record_computer), _| {
                !Self::matches_transfer(computer, space_id, record_space, record_computer)
            });
        }
    }

    fn matches_transfer(
        computer: Option<&str>,
        space_id: Option<&str>,
        record_space: &Option<String>,
        record_computer: &str,
    ) -> bool {
        let computer_matches = computer.is_none_or(|computer| record_computer == computer);
        record_space.as_deref() == space_id && computer_matches
    }

    /// Removes one Computer's transfer artifacts and records before its
    /// Workspace volume is deleted or the Worker is recreated.
    pub(super) async fn remove_transfers_for_computer(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        self.sweep_transfers(Some(computer), space_id).await?;
        self.forget_transfers(Some(computer), space_id);
        Ok(())
    }

    /// Removes every transfer artifact of one Space.
    pub(super) async fn remove_transfers_for_space(&self, space_id: &str) -> Result<(), Error> {
        self.sweep_transfers(None, Some(space_id)).await?;
        self.forget_transfers(None, Some(space_id));
        Ok(())
    }

    async fn create_transfer_container(&self, name: &str, body: Value) -> Result<String, Error> {
        let path = format!("/containers/create?name={}", encode_component(name));
        let created = self
            .docker
            .call(DockerRequest::post(path).json(body))
            .await?;
        created
            .get("Id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Error::Docker("Docker did not return a container id".to_owned()))
    }

    /// Creates a uniquely named credential volume and verifies Docker returned
    /// the volume this process labelled, never a same-named pre-existing one.
    async fn create_secret_volume(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<String, Error> {
        let token = Id::new().to_string();
        let name = format!("neha-xfer-{token}");
        let mut labels = labels.clone();
        labels.insert(TRANSFER_TOKEN_LABEL.to_owned(), token.clone());
        let created = self
            .docker
            .call(
                DockerRequest::post("/volumes/create")
                    .json(json!({"Name": name, "Labels": labels})),
            )
            .await?;
        let returned_name = created.get("Name").and_then(Value::as_str);
        let returned_token = created
            .get("Labels")
            .and_then(|labels| labels.get(TRANSFER_TOKEN_LABEL))
            .and_then(Value::as_str);
        if returned_name != Some(name.as_str()) || returned_token != Some(token.as_str()) {
            return Err(Error::Conflict(
                "Docker returned a different transfer credential volume".to_owned(),
            ));
        }
        Ok(name)
    }

    /// Creates and starts the one-shot transfer container, staging credentials
    /// through a separate never-started container.
    async fn start_transfer(&self, spec: &TransferSpec) -> Result<(String, String), Error> {
        let labels = transfer_labels(
            self.settings.mode,
            spec.kind,
            &spec.computer,
            spec.space_id.as_deref(),
            spec.generation,
        );
        let id = Id::new().to_string();
        let staging_name = format!("neha-xfer-stage-{id}");
        let container_name = format!("neha-xfer-{}-{id}", spec.kind.as_str());
        let secrets = self.create_secret_volume(&labels).await?;
        let staged = async {
            let tar = credentials_tar(&credential_files(spec))?;
            let staging = self
                .create_transfer_container(
                    &staging_name,
                    staging_config(&spec.image, &labels, &secrets),
                )
                .await?;
            let uploaded = self.docker.put_archive(&staging, STAGING_DIR, tar).await;
            let removed = self.remove_container(&staging).await;
            uploaded?;
            removed?;
            let body = serde_json::to_value(container_config(
                spec,
                &self.settings,
                labels.clone(),
                &secrets,
            ))
            .map_err(|error| {
                Error::Internal(format!("the transfer config is not JSON: {error}"))
            })?;
            let container = self
                .create_transfer_container(&container_name, body)
                .await?;
            if let Err(error) = self.container_action(&container, "start").await {
                let _ = self.remove_container(&container).await;
                return Err(error);
            }
            Ok::<_, Error>(container)
        }
        .await;
        match staged {
            Ok(container) => Ok((container, secrets)),
            Err(error) => {
                let _ = self.remove_volume(&secrets).await;
                Err(error)
            }
        }
    }

    /// Starts an asynchronous archive for one stopped Worker.
    pub async fn archive_worker(
        self: &Arc<Self>,
        computer: &str,
        epoch: u64,
        request: ArchiveRequest,
    ) -> Result<u64, Error> {
        let space_id = request.space_id.as_deref();
        let operation = self.locks.computer(space_id, computer)?;
        self.enforce_epoch(space_id, epoch)?;
        let generation = request.generation;
        self.check_generation_and_workspace(computer, space_id, &request.workspace, generation)?;
        self.settings
            .image_allowlist
            .check(&self.settings.image, None)
            .map_err(|error| Error::BadRequest(error.to_string()))?;
        request.validate_upload_url().map_err(Error::BadRequest)?;
        let headers = encode_transfer_headers(&request.headers).map_err(Error::BadRequest)?;
        let manifest = request
            .multipart
            .as_ref()
            .map(encode_archive_parts)
            .transpose()
            .map_err(Error::BadRequest)?;
        let mounts = workspace_mounts(&self.settings.storage, computer, space_id)?;
        if !self.workspace_exists(computer, space_id, &mounts).await? {
            return Err(Error::NotFound);
        }
        self.ensure_worker_idle(computer, space_id).await?;
        if let Some(restore) = self.transfer_record(TransferKind::Restore, computer, space_id) {
            match restore.state {
                TransferState::Running => {
                    return Err(Error::Conflict(
                        "a restore has not completed for this Worker".to_owned(),
                    ));
                }
                TransferState::Failed => {
                    return Err(Error::Conflict(
                        "the last restore failed; delete and restore again".to_owned(),
                    ));
                }
                _ => {}
            }
        }
        if let Some(record) = self.transfer_record(TransferKind::Archive, computer, space_id) {
            if generation < record.generation {
                return Err(Error::Conflict(format!(
                    "archive generation {generation} is older than the recorded generation {}",
                    record.generation
                )));
            }
            if generation == record.generation {
                if record.cancelled {
                    return Err(Error::Conflict(
                        "this archive generation was cancelled".to_owned(),
                    ));
                }
                return Ok(generation);
            }
            if record.state == TransferState::Running {
                return Err(Error::Conflict(
                    "an archive is still running for this Worker".to_owned(),
                ));
            }
        }
        let image = match &self.settings.worker_bin {
            Some(worker_bin) => worker_bin.image.clone(),
            None => self.resolve_transfer_image(&self.settings.image).await?,
        };
        self.sweep_transfers(Some(computer), space_id).await?;
        let token = self.next_transfer_token();
        let spec = TransferSpec {
            kind: TransferKind::Archive,
            computer: computer.to_owned(),
            space_id: space_id.map(str::to_owned),
            generation,
            token,
            image,
            workspace: mounts,
            sha256: None,
            url: request.url,
            headers,
            manifest,
        };
        self.spawn_transfer(spec, operation).await
    }

    /// Cancels one uncommitted archive generation.
    pub async fn cancel_archive_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        generation: u64,
    ) -> Result<(), Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        self.enforce_epoch(space_id, epoch)?;
        let mounts = workspace_mounts(&self.settings.storage, computer, space_id)?;
        if !self.workspace_exists(computer, space_id, &mounts).await? {
            return Err(Error::NotFound);
        }
        let (container, volume) = {
            let mut table = self
                .transfers
                .lock()
                .map_err(|_| Error::Internal("the transfer table is poisoned".to_owned()))?;
            let Some(record) = table
                .map_mut(TransferKind::Archive)
                .get_mut(&key(computer, space_id))
            else {
                return Err(Error::Conflict("the archive generation changed".to_owned()));
            };
            if generation == 0 || record.generation != generation {
                return Err(Error::Conflict("the archive generation changed".to_owned()));
            }
            if record.state == TransferState::Complete {
                return Err(Error::Conflict("the archive has completed".to_owned()));
            }
            record.cancelled = true;
            (record.container.clone(), record.volume.clone())
        };
        if let Some(container) = &container {
            self.remove_container(container).await?;
        }
        if let Some(volume) = &volume {
            self.remove_volume(volume).await?;
        }
        let mut table = self
            .transfers
            .lock()
            .map_err(|_| Error::Internal("the transfer table is poisoned".to_owned()))?;
        if let Some(record) = table
            .map_mut(TransferKind::Archive)
            .get_mut(&key(computer, space_id))
            && record.cancelled
        {
            record.state = TransferState::Failed;
            record.container = None;
            record.volume = None;
        }
        Ok(())
    }

    /// Returns the archive state for one Worker without requiring an epoch.
    pub async fn archive_status(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<ArchiveStatusResponse, Error> {
        let mounts = workspace_mounts(&self.settings.storage, computer, space_id)?;
        if !self.workspace_exists(computer, space_id, &mounts).await? {
            return Err(Error::NotFound);
        }
        let Some(record) = self.transfer_record(TransferKind::Archive, computer, space_id) else {
            return Ok(ArchiveStatusResponse {
                state: TransferState::None,
                generation: 0,
                sha256: None,
                bytes: None,
                parts: None,
            });
        };
        Ok(ArchiveStatusResponse {
            state: record.state,
            generation: record.generation,
            sha256: record.sha256,
            bytes: record.bytes,
            parts: record.parts,
        })
    }

    /// Starts an asynchronous restore for one Computer.
    pub async fn restore_worker(
        self: &Arc<Self>,
        computer: &str,
        epoch: u64,
        request: RestoreRequest,
    ) -> Result<u64, Error> {
        let space_id = request.space_id.as_deref();
        let operation = self.locks.computer(space_id, computer)?;
        self.enforce_epoch(space_id, epoch)?;
        let generation = request.generation;
        self.check_generation_and_workspace(computer, space_id, &request.workspace, generation)?;
        let requested_image = request
            .image
            .as_deref()
            .map(str::trim)
            .filter(|image| !image.is_empty());
        self.settings
            .image_allowlist
            .check(&self.settings.image, requested_image)
            .map_err(|error| Error::BadRequest(error.to_string()))?;
        if request.token.is_empty() {
            return Err(Error::BadRequest("token is required".to_owned()));
        }
        validate_transfer_url(&request.download_url, "download_url").map_err(Error::BadRequest)?;
        let headers =
            encode_transfer_headers(&request.download_headers).map_err(Error::BadRequest)?;
        let sha256 = normalize_sha256(&request.sha256).map_err(Error::BadRequest)?;
        let image = match requested_image {
            Some(image) => {
                validate_worker_image(Some(image))
                    .map_err(|error| Error::BadRequest(error.to_string()))?;
                image.to_owned()
            }
            None => self.settings.image.clone(),
        };
        let mounts = workspace_mounts(&self.settings.storage, computer, space_id)?;
        let exists = self.workspace_exists(computer, space_id, &mounts).await?;
        self.ensure_worker_idle(computer, space_id).await?;
        if self
            .transfer_record(TransferKind::Archive, computer, space_id)
            .is_some_and(|record| record.state == TransferState::Running)
        {
            return Err(Error::Conflict(
                "an archive is still running for this Worker".to_owned(),
            ));
        }
        if let Some(record) = self.transfer_record(TransferKind::Restore, computer, space_id) {
            if record.generation != generation {
                return Err(Error::Conflict(
                    "a different restore generation is already recorded for this Computer"
                        .to_owned(),
                ));
            }
            return match record.state {
                TransferState::Failed => Err(Error::Conflict(
                    "the last restore failed; delete and restore again".to_owned(),
                )),
                _ => Ok(generation),
            };
        }
        if exists {
            return Err(Error::Conflict(
                "a Worker Workspace already exists for this Computer".to_owned(),
            ));
        }
        let image = match &self.settings.worker_bin {
            Some(worker_bin) => worker_bin.image.clone(),
            None => self.resolve_transfer_image(&image).await?,
        };
        match &self.settings.storage {
            StorageBackend::PerComputerVolume { .. } => {
                let Some(volume) = mounts.volume.as_deref() else {
                    return Err(Error::Internal(
                        "the Workspace plan carried no volume".to_owned(),
                    ));
                };
                self.ensure_volume(volume, computer, space_id).await?;
            }
            StorageBackend::HostBind { .. } | StorageBackend::SharedVolumeSubpath { .. } => {
                self.prepare_standalone_workspace(&request.workspace, space_id, computer)
                    .await?;
            }
        }
        self.sweep_transfers(Some(computer), space_id).await?;
        let token = self.next_transfer_token();
        let spec = TransferSpec {
            kind: TransferKind::Restore,
            computer: computer.to_owned(),
            space_id: space_id.map(str::to_owned),
            generation,
            token,
            image,
            workspace: mounts,
            sha256: Some(sha256),
            url: request.download_url,
            headers,
            manifest: None,
        };
        self.spawn_transfer(spec, operation).await
    }

    /// Returns the restore state for one Worker without requiring an epoch.
    pub async fn restore_status(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<RestoreStatusResponse, Error> {
        let mounts = workspace_mounts(&self.settings.storage, computer, space_id)?;
        if !self.workspace_exists(computer, space_id, &mounts).await? {
            return Err(Error::NotFound);
        }
        let Some(record) = self.transfer_record(TransferKind::Restore, computer, space_id) else {
            return Ok(RestoreStatusResponse {
                state: TransferState::None,
                generation: 0,
            });
        };
        Ok(RestoreStatusResponse {
            state: record.state,
            generation: record.generation,
        })
    }

    /// Starts one transfer on its own task and awaits the answer on the normal
    /// path. A disconnected HTTP client drops this future, but the spawned task
    /// keeps the per-Computer lock until the container is recorded, so the
    /// container can never outlive the Supervisor's knowledge of it.
    async fn spawn_transfer(
        self: &Arc<Self>,
        spec: TransferSpec,
        operation: super::Operation,
    ) -> Result<u64, Error> {
        let generation = spec.generation;
        let supervisor = Arc::clone(self);
        let task = tokio::spawn(async move {
            let _operation = operation;
            let (container, volume) = match supervisor.start_transfer(&spec).await {
                Ok(value) => value,
                Err(error) => {
                    // Clean up immediately; a failed sweep stays visible to the
                    // next idempotent transfer/delete/purge sweep.
                    let _ = supervisor
                        .sweep_transfers(Some(&spec.computer), spec.space_id.as_deref())
                        .await;
                    return Err(error);
                }
            };
            let task = TransferTask::new(&spec, container, volume);
            supervisor.insert_transfer_record(&task);
            supervisor.spawn_transfer_waiter(task);
            Ok(generation)
        });
        match task.await {
            Ok(result) => result,
            Err(error) => Err(Error::Internal(format!(
                "the transfer task did not finish: {error}"
            ))),
        }
    }

    fn spawn_transfer_waiter(self: &Arc<Self>, task: TransferTask) {
        let supervisor = Arc::clone(self);
        tokio::spawn(async move {
            supervisor.wait_for_transfer(&task).await;
        });
    }

    async fn read_archive_result(&self, container: &str) -> Option<ArchiveMetadata> {
        let logs = self.docker.logs(container).await.ok()?;
        parse_archive_result(&logs)
    }

    async fn wait_for_transfer(&self, task: &TransferTask) {
        let deadline = Instant::now() + task.kind.deadline();
        let mut result: Result<Option<ArchiveMetadata>, ()> = Err(());
        loop {
            match self
                .docker
                .call(DockerRequest::get(format!(
                    "/containers/{}/json",
                    encode_component(&task.container)
                )))
                .await
            {
                Ok(info) => {
                    if info.pointer("/State/Running").and_then(Value::as_bool) == Some(false) {
                        let exited_ok =
                            info.pointer("/State/ExitCode").and_then(Value::as_i64) == Some(0);
                        if exited_ok {
                            result = match task.kind {
                                TransferKind::Archive => self
                                    .read_archive_result(&task.container)
                                    .await
                                    .map(Some)
                                    .ok_or(()),
                                TransferKind::Restore => Ok(None),
                            };
                        }
                        break;
                    }
                }
                Err(error) if error.is_not_found() => break,
                Err(_) => {}
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(TRANSFER_POLL).await;
        }
        if result.is_err() {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer.failed",
                computer_id = task.computer,
                generation = task.generation,
                transfer = task.kind.as_str(),
                "a Workspace transfer did not complete"
            );
        }
        // The Space deletes the Worker as soon as status reports a terminal
        // state, so the container and its credential volume must be gone
        // first: Docker refuses to remove a Workspace volume still in use.
        let mut cleaned = false;
        for attempt in 0..3 {
            if self.remove_container(&task.container).await.is_ok()
                && self.remove_volume(&task.volume).await.is_ok()
            {
                cleaned = true;
                break;
            }
            if attempt < 2 {
                tokio::time::sleep(TRANSFER_POLL).await;
            }
        }
        if !cleaned {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer.cleanup_failed",
                computer_id = task.computer,
                generation = task.generation,
                "a finished transfer could not be cleaned up"
            );
        }
        self.finish_transfer(task, result, cleaned);
    }

    fn finish_transfer(
        &self,
        task: &TransferTask,
        result: Result<Option<ArchiveMetadata>, ()>,
        cleaned: bool,
    ) {
        let mut table = self
            .transfers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = table
            .map_mut(task.kind)
            .get_mut(&key(&task.computer, task.space_id.as_deref()))
        else {
            return;
        };
        if record.generation != task.generation || record.token != task.token {
            return;
        }
        if cleaned {
            record.container = None;
            record.volume = None;
        }
        if !cleaned || record.cancelled {
            record.state = TransferState::Failed;
            return;
        }
        match (task.kind, result) {
            (TransferKind::Archive, Ok(Some(metadata))) => {
                record.state = TransferState::Complete;
                record.sha256 = Some(metadata.sha256);
                record.bytes = Some(metadata.bytes);
                record.parts = metadata.parts;
            }
            (TransferKind::Restore, Ok(None)) => {
                record.state = TransferState::Complete;
            }
            _ => {
                record.state = TransferState::Failed;
            }
        }
    }
}

#[cfg(test)]
mod tests;
