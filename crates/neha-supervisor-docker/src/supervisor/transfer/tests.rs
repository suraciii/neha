use super::*;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use futures_util::future::BoxFuture;

use crate::docker::{Docker, DockerError};
use crate::worker::{owner_labels, volume_name};

const TEST_COMPUTER: &str = "01a22192-5fb4-705f-b0c8-9cf53048763a";

#[test]
fn the_archive_result_is_the_last_metadata_line_and_parts_are_kept() {
    let stdout = br#"noise
{"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","bytes":42,"parts":3}
"#;
    let metadata = parse_archive_result(stdout).unwrap();
    assert_eq!(metadata.parts, Some(3));
    assert_eq!(metadata.bytes, 42);
    assert_eq!(parse_archive_result(b"not the result"), None);
}

#[test]
fn credential_files_are_0400_and_owned_by_the_worker_user() {
    let tar = credentials_tar(&[("url", b"http://example.invalid/archive")]).unwrap();
    let mut archive = tar::Archive::new(&tar[..]);
    let entry = archive.entries().unwrap().next().unwrap().unwrap();
    let header = entry.header();
    assert_eq!(header.mode().unwrap(), CREDENTIAL_MODE);
    assert_eq!(header.uid().unwrap(), CREDENTIAL_UID);
    assert_eq!(header.gid().unwrap(), CREDENTIAL_GID);
    assert_eq!(header.entry_type(), tar::EntryType::Regular);
    assert_eq!(entry.path().unwrap().to_str(), Some("url"));
}

fn local_settings() -> Settings {
    Settings {
        mode: RuntimeMode::Local,
        image: "neha-worker:test".to_owned(),
        worker_bin: None,
        image_allowlist: neha::cluster::WorkerImageAllowlist::default(),
        pull_missing: false,
        storage: StorageBackend::PerComputerVolume {
            volume_prefix: "neha-local-ws".to_owned(),
        },
        network: "neha-local-workers".to_owned(),
        egress: None,
        extra_hosts: Vec::new(),
        bridge_port: 0,
        space_url: None,
        public_host: None,
        resources: crate::config::Resources::default(),
        max_active: None,
        max_queue: None,
    }
}

fn spec(workspace: WorkspaceMount, kind: TransferKind) -> TransferSpec {
    TransferSpec {
        kind,
        computer: "computer".to_owned(),
        space_id: Some("space".to_owned()),
        generation: 4,
        token: 1,
        image: "neha-worker:test".to_owned(),
        workspace,
        sha256: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
        url: "http://example.invalid/archive".to_owned(),
        headers: "{}".to_owned(),
        manifest: None,
    }
}

#[test]
fn the_archive_container_is_restricted_and_carries_no_worker_secrets() {
    let labels = transfer_labels(
        RuntimeMode::Standalone,
        TransferKind::Archive,
        "computer",
        Some("space"),
        4,
    );
    let workspace = workspace_mounts(
        &StorageBackend::PerComputerVolume {
            volume_prefix: "neha-ws".to_owned(),
        },
        "computer",
        Some("space"),
    )
    .unwrap();
    let settings = local_settings();
    let value = serde_json::to_value(container_config(
        &spec(workspace, TransferKind::Archive),
        &settings,
        labels,
        "neha-xfer-volume",
    ))
    .unwrap();
    assert_eq!(value["User"], "10001:10001");
    assert_eq!(value["Entrypoint"], json!(["/usr/local/bin/neha-worker"]));
    assert_eq!(value["Cmd"], json!(["--internal-archive-pack"]));
    assert_eq!(value["HostConfig"]["ReadonlyRootfs"], true);
    assert_eq!(value["HostConfig"]["CapDrop"], json!(["ALL"]));
    assert_eq!(
        value["HostConfig"]["SecurityOpt"],
        json!(["no-new-privileges"])
    );
    assert_eq!(value["HostConfig"]["NetworkMode"], "neha-local-workers");
    let env = value["Env"].as_array().unwrap();
    assert!(env.iter().any(|value| value == "NEHA_XFER_RESULT=stdout"));
    assert!(
        env.iter()
            .all(|value| !value.as_str().unwrap_or("").contains("TOKEN"))
    );
    let mounts = value["HostConfig"]["Mounts"].as_array().unwrap();
    assert_eq!(mounts.len(), 2);
    assert_eq!(mounts[0]["Target"], "/workspace");
    assert_eq!(mounts[0]["ReadOnly"], true);
    assert_eq!(mounts[1]["Target"], "/run/neha-xfer");
    assert_eq!(mounts[1]["ReadOnly"], true);
    assert_eq!(value["Labels"]["neha.transfer"], "1");
    assert!(value["Labels"].get("neha.worker").is_none());
}

#[test]
fn the_restore_container_carries_the_expected_digest_not_a_result_channel() {
    let labels = transfer_labels(
        RuntimeMode::Local,
        TransferKind::Restore,
        "computer",
        None,
        2,
    );
    let workspace = workspace_mounts(
        &StorageBackend::PerComputerVolume {
            volume_prefix: "neha-ws".to_owned(),
        },
        "computer",
        None,
    )
    .unwrap();
    let settings = local_settings();
    let sha = "a".repeat(64);
    let mut restore = spec(workspace, TransferKind::Restore);
    restore.sha256 = Some(sha.clone());
    let value = serde_json::to_value(container_config(
        &restore,
        &settings,
        labels,
        "neha-xfer-volume",
    ))
    .unwrap();
    assert_eq!(value["Cmd"], json!(["--internal-archive-unpack"]));
    let env = value["Env"].as_array().unwrap();
    assert!(
        env.iter()
            .any(|value| value == &format!("NEHA_XFER_SHA256={sha}"))
    );
    assert!(
        env.iter()
            .all(|value| !value.as_str().unwrap_or("").contains("NEHA_XFER_RESULT"))
    );
    assert_eq!(value["Labels"]["neha.local.supervisor"], "1");
    assert!(value["HostConfig"]["Mounts"][0].get("ReadOnly").is_none());
}

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<DockerRequest>>,
    containers: Mutex<HashMap<String, Value>>,
    volumes: Mutex<HashMap<String, Value>>,
    logs: Mutex<HashMap<String, Vec<u8>>>,
    created: Mutex<Vec<Value>>,
    listed_containers: Mutex<Vec<Value>>,
    listed_volumes: Mutex<Vec<Value>>,
    hold: AtomicBool,
    poison_volume: AtomicBool,
    image_missing: AtomicBool,
    fail_staging_remove: AtomicBool,
    fail_container_remove: AtomicBool,
    inspect_failures: std::sync::atomic::AtomicUsize,
}

impl Fake {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn seed_workspace(&self) {
        let labels =
            serde_json::to_value(owner_labels(RuntimeMode::Local, TEST_COMPUTER, None)).unwrap();
        self.volumes
            .lock()
            .unwrap()
            .insert(volume_name("neha-local-ws", None, TEST_COMPUTER), labels);
    }

    fn exit(&self, id: &str) {
        let mut containers = self.containers.lock().unwrap();
        let Some(container) = containers.get_mut(id) else {
            return;
        };
        if container.pointer("/State/Running").and_then(Value::as_bool) != Some(true) {
            return;
        }
        container["State"]["Running"] = json!(false);
        container["State"]["ExitCode"] = json!(0);
        if id.starts_with("neha-xfer-archive-") {
            let sha = "a".repeat(64);
            self.logs.lock().unwrap().insert(
                id.to_owned(),
                format!("{{\"sha256\":\"{sha}\",\"bytes\":42,\"parts\":3}}\n").into_bytes(),
            );
        }
    }

    fn created_transfers(&self, kind: &str) -> Vec<Value> {
        self.created
            .lock()
            .unwrap()
            .iter()
            .filter(|body| body["Labels"][TRANSFER_KIND_LABEL] == kind && body.get("Cmd").is_some())
            .cloned()
            .collect()
    }

    fn deleted(&self, prefix: &str) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|request| {
                request.method == crate::docker::DockerMethod::Delete
                    && request.path.starts_with(prefix)
            })
            .map(|request| {
                request
                    .path
                    .trim_start_matches(prefix)
                    .split('?')
                    .next()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }
}

impl Docker for Fake {
    fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>> {
        self.calls.lock().unwrap().push(request.clone());
        Box::pin(async move {
            let path = request.path.as_str();
            match (request.method, path) {
                (crate::docker::DockerMethod::Get, path)
                    if path.starts_with("/containers/json") =>
                {
                    Ok(json!(self.listed_containers.lock().unwrap().clone()))
                }
                (crate::docker::DockerMethod::Get, path) if path.starts_with("/volumes?") => {
                    Ok(json!({"Volumes": self.listed_volumes.lock().unwrap().clone()}))
                }
                (crate::docker::DockerMethod::Get, path)
                    if path.starts_with("/images/") && path.ends_with("/json") =>
                {
                    if self.image_missing.load(Ordering::SeqCst) {
                        Err(DockerError::http(&request, 404, "no such image"))
                    } else {
                        Ok(json!({"Id": "sha256:test-image"}))
                    }
                }
                (crate::docker::DockerMethod::Get, path) if path.starts_with("/volumes/") => {
                    let name = path
                        .trim_start_matches("/volumes/")
                        .split('?')
                        .next()
                        .unwrap();
                    self.volumes
                        .lock()
                        .unwrap()
                        .get(name)
                        .map(|labels| json!({"Name": name, "Labels": labels}))
                        .ok_or_else(|| DockerError::http(&request, 404, "no such volume"))
                }
                (crate::docker::DockerMethod::Post, "/volumes/create") => {
                    let body = request.body.clone().unwrap_or(json!({}));
                    let name = body["Name"].as_str().unwrap_or("").to_owned();
                    let labels = body["Labels"].clone();
                    if self.poison_volume.load(Ordering::SeqCst) {
                        return Ok(json!({"Name": name, "Labels": {}}));
                    }
                    self.volumes
                        .lock()
                        .unwrap()
                        .insert(name.clone(), labels.clone());
                    Ok(json!({"Name": name, "Labels": labels}))
                }
                (crate::docker::DockerMethod::Delete, path) if path.starts_with("/volumes/") => {
                    let name = path
                        .trim_start_matches("/volumes/")
                        .split('?')
                        .next()
                        .unwrap();
                    self.volumes.lock().unwrap().remove(name);
                    Ok(Value::Null)
                }
                (crate::docker::DockerMethod::Post, path)
                    if path.starts_with("/containers/create") =>
                {
                    let name = path.split("name=").nth(1).unwrap().to_owned();
                    let body = request.body.clone().unwrap_or(Value::Null);
                    self.created.lock().unwrap().push(body);
                    self.containers.lock().unwrap().insert(
                        name.clone(),
                        json!({"State": {"Running": true, "ExitCode": 0}}),
                    );
                    Ok(json!({"Id": name}))
                }
                (crate::docker::DockerMethod::Post, path)
                    if path.starts_with("/containers/") && path.ends_with("/start") =>
                {
                    let id = path
                        .trim_start_matches("/containers/")
                        .trim_end_matches("/start");
                    if !self.hold.load(Ordering::SeqCst) {
                        self.exit(id);
                    }
                    Ok(Value::Null)
                }
                (crate::docker::DockerMethod::Get, path)
                    if path.starts_with("/containers/") && path.ends_with("/json") =>
                {
                    if path.starts_with("/containers/neha-xfer-archive-")
                        && self.inspect_failures.load(Ordering::SeqCst) > 0
                    {
                        self.inspect_failures.fetch_sub(1, Ordering::SeqCst);
                        return Err(DockerError::http(&request, 500, "transient inspect"));
                    }
                    let id = path
                        .trim_start_matches("/containers/")
                        .trim_end_matches("/json");
                    if !self.hold.load(Ordering::SeqCst) {
                        self.exit(id);
                    }
                    self.containers
                        .lock()
                        .unwrap()
                        .get(id)
                        .cloned()
                        .ok_or_else(|| DockerError::http(&request, 404, "no such container"))
                }
                (crate::docker::DockerMethod::Delete, path) if path.starts_with("/containers/") => {
                    let id = path
                        .trim_start_matches("/containers/")
                        .split('?')
                        .next()
                        .unwrap();
                    if (self.fail_container_remove.load(Ordering::SeqCst)
                        && (id.starts_with("neha-xfer-archive-")
                            || id.starts_with("neha-xfer-restore-")))
                        || (self.fail_staging_remove.load(Ordering::SeqCst)
                            && id.starts_with("neha-xfer-stage-"))
                    {
                        return Err(DockerError::http(&request, 500, "cannot remove container"));
                    }
                    self.containers.lock().unwrap().remove(id);
                    Ok(Value::Null)
                }
                _ => Err(DockerError::http(&request, 404, "unexpected request")),
            }
        })
    }

    fn stream<'a>(&'a self, _request: DockerRequest) -> BoxFuture<'a, Result<(), DockerError>> {
        Box::pin(async { Ok(()) })
    }

    fn put_archive<'a>(
        &'a self,
        _container: &'a str,
        _path: &'a str,
        _tar: Vec<u8>,
    ) -> BoxFuture<'a, Result<(), DockerError>> {
        Box::pin(async { Ok(()) })
    }

    fn logs<'a>(&'a self, container: &'a str) -> BoxFuture<'a, Result<Vec<u8>, DockerError>> {
        let logs = self
            .logs
            .lock()
            .unwrap()
            .get(container)
            .cloned()
            .unwrap_or_default();
        Box::pin(async move { Ok(logs) })
    }
}

fn supervisor(fake: &Arc<Fake>) -> Arc<Supervisor> {
    supervisor_with(fake, false)
}

fn supervisor_with(fake: &Arc<Fake>, pull_missing: bool) -> Arc<Supervisor> {
    let mut settings = local_settings();
    settings.pull_missing = pull_missing;
    Arc::new(Supervisor::new(
        Arc::clone(fake) as Arc<dyn Docker>,
        settings,
        Arc::new(std::sync::RwLock::new(None)),
    ))
}

fn injected_supervisor(
    fake: &Arc<Fake>,
    worker_bin: crate::worker_bin::WorkerBin,
) -> Arc<Supervisor> {
    let mut settings = local_settings();
    settings.worker_bin = Some(worker_bin);
    Arc::new(Supervisor::new(
        Arc::clone(fake) as Arc<dyn Docker>,
        settings,
        Arc::new(std::sync::RwLock::new(None)),
    ))
}

fn archive_request(generation: u64) -> ArchiveRequest {
    ArchiveRequest {
        space_id: None,
        workspace: expected_workspace(TEST_COMPUTER, None),
        public_host: None,
        generation,
        url: "https://example.invalid/archive?signature=one".to_owned(),
        headers: BTreeMap::new(),
        multipart: None,
    }
}

fn restore_request(generation: u64) -> RestoreRequest {
    RestoreRequest {
        space_id: None,
        workspace: expected_workspace(TEST_COMPUTER, None),
        public_host: None,
        token: "computer-token".to_owned(),
        image: None,
        generation,
        download_url: "https://example.invalid/archive?signature=one".to_owned(),
        download_headers: BTreeMap::new(),
        sha256: "a".repeat(64),
    }
}

async fn wait_archive(supervisor: &Supervisor, generation: u64) -> ArchiveStatusResponse {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = supervisor
                .archive_status(TEST_COMPUTER, None)
                .await
                .unwrap();
            if status.generation == generation
                && matches!(
                    status.state,
                    TransferState::Complete | TransferState::Failed
                )
            {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the archive did not finish")
}

async fn wait_restore(supervisor: &Supervisor, generation: u64) -> RestoreStatusResponse {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = supervisor
                .restore_status(TEST_COMPUTER, None)
                .await
                .unwrap();
            if status.generation == generation && status.state == TransferState::Complete {
                return status;
            }
            if status.generation == generation && status.state == TransferState::Failed {
                panic!("the restore failed: {status:?}");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the restore did not finish")
}

#[tokio::test]
async fn an_archive_reports_complete_only_after_its_artifacts_are_gone() {
    let fake = Fake::new();
    fake.seed_workspace();
    let supervisor = supervisor(&fake);
    assert_eq!(
        supervisor
            .archive_worker(TEST_COMPUTER, 1, archive_request(1))
            .await
            .unwrap(),
        1
    );
    let status = wait_archive(&supervisor, 1).await;
    assert_eq!(status.sha256.as_deref(), Some("a".repeat(64).as_str()));
    assert_eq!(status.bytes, Some(42));
    assert_eq!(status.parts, Some(3));

    assert!(fake.containers.lock().unwrap().is_empty());
    {
        let volumes = fake.volumes.lock().unwrap();
        assert_eq!(volumes.len(), 1);
        assert!(volumes.contains_key(&volume_name("neha-local-ws", None, TEST_COMPUTER)));
    }
    let created = fake.created_transfers("archive");
    assert_eq!(created.len(), 1);
    let body = &created[0];
    assert_eq!(body["HostConfig"]["ReadonlyRootfs"], true);
    assert_eq!(body["HostConfig"]["Mounts"][0]["Target"], "/workspace");
    assert_eq!(body["HostConfig"]["Mounts"][0]["ReadOnly"], true);
    assert_eq!(body["HostConfig"]["Mounts"][1]["ReadOnly"], true);
    assert!(
        body["Env"]
            .as_array()
            .unwrap()
            .iter()
            .all(|value| !value.as_str().unwrap_or("").contains("signature=one"))
    );
}

#[tokio::test]
async fn a_running_archive_fences_generations_and_lifecycle() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.hold.store(true, Ordering::SeqCst);
    let supervisor = supervisor(&fake);
    supervisor
        .archive_worker(TEST_COMPUTER, 1, archive_request(1))
        .await
        .unwrap();
    supervisor
        .archive_worker(TEST_COMPUTER, 1, archive_request(1))
        .await
        .unwrap();
    assert_eq!(fake.created_transfers("archive").len(), 1);
    assert_eq!(
        supervisor
            .archive_status(TEST_COMPUTER, None)
            .await
            .unwrap()
            .state,
        TransferState::Running
    );
    assert!(matches!(
        supervisor
            .archive_worker(TEST_COMPUTER, 1, archive_request(2))
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        supervisor
            .start_worker_with_request(
                TEST_COMPUTER,
                None,
                1,
                &neha::cluster::StartWorkerRequest::default()
            )
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        supervisor.start_reset_worker(TEST_COMPUTER, None, 1).await,
        Err(Error::Conflict(_))
    ));

    supervisor
        .cancel_archive_worker(TEST_COMPUTER, None, 1, 1)
        .await
        .unwrap();
    let status = supervisor
        .archive_status(TEST_COMPUTER, None)
        .await
        .unwrap();
    assert_eq!(status.state, TransferState::Failed);
    assert_eq!(status.generation, 1);
    assert!(fake.containers.lock().unwrap().is_empty());
    assert_eq!(fake.volumes.lock().unwrap().len(), 1);
    assert!(matches!(
        supervisor
            .archive_worker(TEST_COMPUTER, 1, archive_request(1))
            .await,
        Err(Error::Conflict(_))
    ));

    fake.hold.store(false, Ordering::SeqCst);
    supervisor
        .archive_worker(TEST_COMPUTER, 1, archive_request(2))
        .await
        .unwrap();
    let status = wait_archive(&supervisor, 2).await;
    assert_eq!(status.generation, 2);
}

#[tokio::test]
async fn a_restore_refuses_an_unrecorded_workspace_and_completes_on_a_fresh_one() {
    let fake = Fake::new();
    fake.seed_workspace();
    let supervisor = supervisor(&fake);
    assert!(matches!(
        supervisor
            .restore_worker(TEST_COMPUTER, 1, restore_request(1))
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(fake.created_transfers("restore").is_empty());
    let status = supervisor
        .restore_status(TEST_COMPUTER, None)
        .await
        .unwrap();
    assert_eq!(status.state, TransferState::None);
    assert_eq!(status.generation, 0);

    supervisor
        .delete_worker(TEST_COMPUTER, None, 1)
        .await
        .unwrap();
    assert!(!fake.volumes.lock().unwrap().contains_key(&volume_name(
        "neha-local-ws",
        None,
        TEST_COMPUTER
    )));
    supervisor
        .restore_worker(TEST_COMPUTER, 1, restore_request(1))
        .await
        .unwrap();
    wait_restore(&supervisor, 1).await;
    assert!(fake.volumes.lock().unwrap().contains_key(&volume_name(
        "neha-local-ws",
        None,
        TEST_COMPUTER
    )));
    assert!(fake.containers.lock().unwrap().is_empty());
    let created = fake.created_transfers("restore");
    assert_eq!(created.len(), 1);
    assert!(
        created[0]["HostConfig"]["Mounts"][0]
            .get("ReadOnly")
            .is_none()
    );
    assert!(created[0]["Env"].as_array().unwrap().iter().any(|value| {
        value
            .as_str()
            .unwrap_or("")
            .starts_with("NEHA_XFER_SHA256=")
    }));
    assert!(
        created[0]["Env"]
            .as_array()
            .unwrap()
            .iter()
            .all(|value| !value.as_str().unwrap_or("").contains("computer-token"))
    );
}

#[tokio::test]
async fn recovery_deletes_only_this_supervisors_transfer_artifacts() {
    let fake = Fake::new();
    fake.listed_containers.lock().unwrap().extend([
        json!({"Id": "worker", "Labels": {"neha.worker": "1"}}),
        json!({"Id": "local-transfer", "Labels": {
            "neha.transfer": "1",
            "neha.local.supervisor": "1",
            "neha.computer_id": TEST_COMPUTER,
        }}),
        json!({"Id": "foreign-transfer", "Labels": {"neha.transfer": "1"}}),
    ]);
    fake.listed_volumes.lock().unwrap().extend([
        json!({"Name": "local-credential", "Labels": {
            "neha.transfer": "1",
            "neha.local.supervisor": "1",
        }}),
        json!({"Name": "foreign-credential", "Labels": {"neha.transfer": "1"}}),
        json!({"Name": "workspace", "Labels": {"neha.worker": "1"}}),
    ]);
    let supervisor = supervisor(&fake);
    supervisor.recover_transfers().await;
    assert_eq!(fake.deleted("/containers/"), vec!["local-transfer"]);
    assert_eq!(fake.deleted("/volumes/"), vec!["local-credential"]);
}

#[tokio::test]
async fn a_credential_volume_that_is_not_ours_is_refused() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.poison_volume.store(true, Ordering::SeqCst);
    let supervisor = supervisor(&fake);
    assert!(matches!(
        supervisor
            .archive_worker(TEST_COMPUTER, 1, archive_request(1))
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(fake.created_transfers("archive").is_empty());
    assert!(fake.deleted("/volumes/").is_empty());
}

#[tokio::test]
async fn a_staging_removal_failure_never_starts_the_transfer() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.fail_staging_remove.store(true, Ordering::SeqCst);
    let supervisor = supervisor(&fake);
    assert!(
        supervisor
            .archive_worker(TEST_COMPUTER, 1, archive_request(1))
            .await
            .is_err()
    );
    assert!(fake.created_transfers("archive").is_empty());
    let status = supervisor
        .archive_status(TEST_COMPUTER, None)
        .await
        .unwrap();
    assert_eq!(status.state, TransferState::None);
    let sweeps = fake
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|request| request.path.starts_with("/containers/json"))
        .count();
    assert!(sweeps >= 2, "the failure must sweep immediately");
}

#[tokio::test]
async fn an_archive_survives_a_transient_inspect_error() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.inspect_failures.store(1, Ordering::SeqCst);
    let supervisor = supervisor(&fake);
    supervisor
        .archive_worker(TEST_COMPUTER, 1, archive_request(1))
        .await
        .unwrap();
    assert_eq!(
        wait_archive(&supervisor, 1).await.state,
        TransferState::Complete
    );
}

#[tokio::test]
async fn delete_sweeps_transfer_artifacts_without_a_record() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.listed_containers.lock().unwrap().push(json!({
        "Id": "stale-transfer",
        "Labels": {
            "neha.transfer": "1",
            "neha.local.supervisor": "1",
            "neha.computer_id": TEST_COMPUTER,
        },
    }));
    fake.listed_volumes.lock().unwrap().push(json!({
        "Name": "stale-credential",
        "Labels": {
            "neha.transfer": "1",
            "neha.local.supervisor": "1",
        },
    }));
    let supervisor = supervisor(&fake);
    supervisor
        .delete_worker(TEST_COMPUTER, None, 1)
        .await
        .unwrap();
    assert!(
        fake.deleted("/containers/")
            .contains(&"stale-transfer".to_owned())
    );
    assert!(
        fake.deleted("/volumes/")
            .contains(&"stale-credential".to_owned())
    );
    assert!(!fake.volumes.lock().unwrap().contains_key(&volume_name(
        "neha-local-ws",
        None,
        TEST_COMPUTER
    )));
}

#[tokio::test]
async fn a_failed_cleanup_is_swept_by_the_next_start() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.fail_container_remove.store(true, Ordering::SeqCst);
    let supervisor = supervisor(&fake);
    supervisor
        .archive_worker(TEST_COMPUTER, 1, archive_request(1))
        .await
        .unwrap();
    assert_eq!(
        wait_archive(&supervisor, 1).await.state,
        TransferState::Failed
    );
    let stale_container = fake
        .containers
        .lock()
        .unwrap()
        .keys()
        .find(|id| id.starts_with("neha-xfer-archive-"))
        .cloned()
        .unwrap();
    fake.listed_containers.lock().unwrap().push(json!({
        "Id": stale_container,
        "Labels": {
            "neha.transfer": "1",
            "neha.local.supervisor": "1",
            "neha.computer_id": TEST_COMPUTER,
        },
    }));
    fake.fail_container_remove.store(false, Ordering::SeqCst);

    assert!(matches!(
        supervisor
            .start_worker_with_request(
                TEST_COMPUTER,
                None,
                1,
                &neha::cluster::StartWorkerRequest::default()
            )
            .await,
        Err(Error::Docker(_))
    ));
    assert!(fake.containers.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_missing_image_is_pulled_or_refused_before_staging() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.image_missing.store(true, Ordering::SeqCst);
    assert!(matches!(
        supervisor(&fake)
            .archive_worker(TEST_COMPUTER, 1, archive_request(1))
            .await,
        Err(Error::Docker(_))
    ));
    assert!(matches!(
        supervisor_with(&fake, true)
            .archive_worker(TEST_COMPUTER, 1, archive_request(1))
            .await,
        Err(Error::ImagePulling)
    ));
    assert!(fake.created_transfers("archive").is_empty());
    assert_eq!(fake.volumes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_injected_archive_runs_the_trusted_image_and_mounts_the_binary_volume() {
    let fake = Fake::new();
    fake.seed_workspace();
    fake.image_missing.store(true, Ordering::SeqCst);
    let worker_bin = crate::worker_bin::WorkerBin {
        image: format!("sha256:{}", "f".repeat(64)),
        volume: format!("neha-worker-bin-{}", "f".repeat(64)),
    };
    let supervisor = injected_supervisor(&fake, worker_bin.clone());
    assert_eq!(
        supervisor
            .archive_worker(TEST_COMPUTER, 1, archive_request(1))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        wait_archive(&supervisor, 1).await.state,
        TransferState::Complete
    );
    let created = fake.created_transfers("archive");
    assert_eq!(created.len(), 1);
    let body = &created[0];
    assert_eq!(body["Image"], worker_bin.image);
    assert_eq!(body["Entrypoint"], json!(["/opt/neha/bin/neha-worker"]));
    assert_eq!(body["Cmd"], json!(["--internal-archive-pack"]));
    assert_eq!(body["HostConfig"]["ReadonlyRootfs"], true);
    let mounts = body["HostConfig"]["Mounts"].as_array().unwrap();
    assert!(mounts.iter().any(|mount| {
        mount["Source"] == worker_bin.volume
            && mount["Target"] == "/opt/neha/bin"
            && mount["ReadOnly"] == true
            && mount["VolumeOptions"]["NoCopy"] == true
    }));
    assert!(
        fake.created
            .lock()
            .unwrap()
            .iter()
            .all(|body| body["Image"] == worker_bin.image),
        "the staging container also uses the trusted Worker binary image"
    );
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| !call.path.starts_with("/images/")),
        "no business image is resolved or run for an injected archive"
    );
}

#[tokio::test]
async fn a_restore_with_a_disallowed_image_is_refused_before_touching_docker() {
    let fake = Fake::new();
    let supervisor = supervisor(&fake);
    let mut request = restore_request(1);
    request.image = Some("evil.example/image:latest".to_owned());
    let error = supervisor
        .restore_worker(TEST_COMPUTER, 1, request)
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::BadRequest(ref message) if message.contains("not allowed")),
        "{error:?}"
    );
    assert!(fake.calls.lock().unwrap().is_empty());
}
