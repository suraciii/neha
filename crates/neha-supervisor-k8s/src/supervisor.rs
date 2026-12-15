//! Kubernetes resource lifecycle and durable epoch fencing.
//!
//! Every mutating HTTP operation first compares `X-Neha-Epoch` with the
//! Per-Worker PVC and per-Space ConfigMap. The process serializes operations
//! per Space. Single-active overlays run one Supervisor replica and recreate
//! it rather than overlap; the Cluster overlay runs two replicas with the
//! Lease-based Leader election, where only the ready Leader issues writes and
//! every write is fenced by its live generation. Absent resources are created
//! with create-only semantics. Existing resources are updated only with their
//! observed `resourceVersion`, and deletes carry the observed `uid` and
//! `resourceVersion` as preconditions.
//!
//! `keep_data=true` retains PVCs until an explicit purge. The Space control
//! plane owns the seven-day retention policy; this process never expires PVCs.
//! A purge leaves a small epoch ConfigMap tombstone (`neha.purged=true`) so a
//! delayed create cannot rebuild a purged Space. Deterministic resource names,
//! create-only writes, and CAS generations let a new process reconcile writes
//! that were still in flight when the previous process exited.
//!
//! A write intent is timestamped immediately before its POST. Its configurable
//! window defaults to 60 seconds: the deployment must bound apiserver request
//! processing to 50 seconds, 5 seconds cover clock margin across NTP-synchronized
//! nodes, and 5 seconds cover intent preparation. Preparation renews the Unix
//! timestamp when its elapsed time would leave less than the apiserver bound
//! plus margin; exhausting the bounded retries returns 503 without a POST. A
//! POST that lands after the window remains a documented residual risk.
//! Because Unix seconds truncate, both request resolution and periodic cleanup
//! expire an intent only when its integer age is strictly greater than the window.
//!
//! Archive and restore are separate asynchronous routes, so an older Supervisor
//! answers them with 404 instead of silently ignoring restore-only fields. The
//! PVC records the accepted generation and the in-flight intent; the transfer
//! Job name carries the generation. `GET /archive|restore` reports `none` when
//! no generation was recorded, `running` while the Job is not terminal,
//! `complete` when the Job completed (for archive, only with a valid
//! termination-log digest and byte count), and `failed` for a failed Job, a
//! completed archive without usable metadata, or a recorded generation whose
//! Job disappeared. A transfer Job keeps its Job and Pod after finishing so the
//! status stays readable, while its short-lived credential Secret is deleted as
//! soon as the Job is terminal and its orphaned generational leftovers are
//! garbage-collected by reconciliation.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Debug;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{
    Capabilities, ConfigMap, Container, EmptyDirVolumeSource, EnvVar, EnvVarSource,
    PersistentVolumeClaim, PersistentVolumeClaimSpec, PersistentVolumeClaimVolumeSource, Pod,
    PodSecurityContext, PodSpec, PodTemplateSpec, ResourceRequirements, SeccompProfile, Secret,
    SecretKeySelector, SecretVolumeSource, SecurityContext, Volume, VolumeMount,
    VolumeResourceRequirements,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::api::{
    Api, DeleteParams, ListParams, Patch, PatchParams, PostParams, Preconditions,
    PropagationPolicy, ResourceExt,
};
use kube::{Client, Resource};
use neha::cluster::{CreateWorkerRequest, CreateWorkerResponse, ResetState, ResetStatusResponse};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;

use crate::cache::{ReflectorCache, job_claim_names, pod_claim_names};
use crate::config::{
    APISERVER_REQUEST_TIMEOUT_SECS, Config, INTENT_WINDOW_MARGIN_SECS, WORKER_ORPHAN_DISCONNECT_ENV,
};
use crate::error::Error;
use crate::leader::{LeaderRuntime, LeaderTasks};
use crate::transfer::{
    self, ARCHIVE_INTENT_ANNOTATION, ARCHIVE_JOB_PREFIX, ArchiveRequest, ArchiveStatusResponse,
    RESTORE_INTENT_ANNOTATION, RESTORE_JOB_PREFIX, RESTORE_STATE_ANNOTATION, RestoreRequest,
    RestoreStatusResponse, TRANSFER_LABEL, TRANSFER_ROLE, TransferKind, TransferState,
    WORKER_BINARY, WORKER_ROLE, XFER_DIR_ENV, XFER_HEADERS_KEY, XFER_MOUNT_PATH, XFER_SHA256_ENV,
    XFER_URL_KEY,
};

const EPOCH_ANNOTATION: &str = "neha.epoch";
const IMAGE_ANNOTATION: &str = "neha.image";
const PUBLIC_HOST_ANNOTATION: &str = "neha.public-host";
const WORKER_LABEL: &str = "neha.worker";
const COMPUTER_LABEL: &str = "neha.computer";
const SPACE_LABEL: &str = "neha.space_id";
const PURGED_DATA_KEY: &str = "neha.purged";
const RESET_STATE_ANNOTATION: &str = "neha.reset-state";
const RESET_GENERATION_ANNOTATION: &str = "neha.reset-generation";
const RESET_GENERATION_LABEL: &str = "neha.reset-generation";
const START_INTENT_ANNOTATION: &str = "neha.start-intent";
const RESET_INTENT_ANNOTATION: &str = "neha.reset-intent";
const INTENT_LABEL: &str = "neha.has-intent";
const PURGE_PENDING_LABEL: &str = "neha.purge-pending";
const PURGED_CLEANED_DATA_KEY: &str = "neha.purged-cleaned";
const PURGED_AT_DATA_KEY: &str = "neha.purged-at";
const EPOCH_ATTEMPTS: usize = 8;
/// Every PVC intent annotation; the intent label stays while any one exists.
const INTENT_ANNOTATIONS: [&str; 4] = [
    START_INTENT_ANNOTATION,
    RESET_INTENT_ANNOTATION,
    ARCHIVE_INTENT_ANNOTATION,
    RESTORE_INTENT_ANNOTATION,
];
/// Transfer Job CPU request.
const TRANSFER_CPU_REQUEST: &str = "100m";
/// Transfer Job CPU limit.
const TRANSFER_CPU_LIMIT: &str = "1";
/// Transfer Job memory request.
const TRANSFER_MEMORY_REQUEST: &str = "128Mi";
/// Transfer Job memory limit.
const TRANSFER_MEMORY_LIMIT: &str = "1Gi";
/// Transfer Job ephemeral-storage request.
const TRANSFER_EPHEMERAL_STORAGE_REQUEST: &str = "128Mi";
/// Transfer Job ephemeral-storage limit (the LimitRange ceiling).
const TRANSFER_EPHEMERAL_STORAGE_LIMIT: &str = "1Gi";

/// Whether a managed resource belongs to a Worker or to a Workspace transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManagedRole {
    Worker,
    Transfer,
}
/// The request budget shared by HTTP handlers and internal release waits.
pub const REQUEST_BUDGET: Duration = Duration::from_secs(9);
/// Upper bound for establishing one authoritative Kubernetes connection.
pub const APISERVER_CONNECT_TIMEOUT_SECS: u64 = 10;
/// Upper bound for writing one authoritative Kubernetes request.
pub const APISERVER_WRITE_TIMEOUT_SECS: u64 = 20;
/// Upper bound for waiting for one authoritative Kubernetes response.
pub const APISERVER_READ_TIMEOUT_SECS: u64 = 20;
/// The single-replica and Leader reconciliation period.
pub const RECONCILE_INTERVAL_SECS: u64 = 60;
/// Creation grace for a transfer credential Secret with no matching Job in a
/// reconcile snapshot.
///
/// Two reconciliation periods cover the window where a concurrent archive or
/// restore POST created the Secret after the pass's Jobs LIST snapshot (and
/// possibly already cleared its intent) but the new Job has not appeared in
/// that older snapshot. A candidate younger than this grace is kept until the
/// next pass; before any older candidate is deleted, the pass also consults a
/// fresh Jobs label LIST.
pub const TRANSFER_SECRET_CREATION_GRACE_SECONDS: u64 = 2 * RECONCILE_INTERVAL_SECS;
/// Time a purge tombstone must age before it may be marked cleaned.
///
/// It must exceed the authoritative request bound (connect + write + read =
/// 50 seconds, matching [`APISERVER_REQUEST_TIMEOUT_SECS`]) plus a 10 second
/// clock/scheduling margin, and cover at least one reconciliation period. Any
/// old Leader's in-flight create has landed or failed by then, so the final
/// empty confirmation cannot race it.
pub const PURGE_QUIESCENCE_SECONDS: u64 = 60;
const _: () = assert!(
    APISERVER_CONNECT_TIMEOUT_SECS + APISERVER_WRITE_TIMEOUT_SECS + APISERVER_READ_TIMEOUT_SECS
        <= APISERVER_REQUEST_TIMEOUT_SECS
);
const _: () = assert!(PURGE_QUIESCENCE_SECONDS >= APISERVER_REQUEST_TIMEOUT_SECS + 10);
const _: () = assert!(PURGE_QUIESCENCE_SECONDS >= RECONCILE_INTERVAL_SECS);
const _: () = assert!(TRANSFER_SECRET_CREATION_GRACE_SECONDS >= RECONCILE_INTERVAL_SECS);

/// The Kubernetes-backed Supervisor.
#[derive(Clone)]
pub struct Supervisor {
    config: Config,
    unix_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pods: Api<Pod>,
    pvcs: Api<PersistentVolumeClaim>,
    secrets: Api<Secret>,
    jobs: Api<Job>,
    config_maps: Api<ConfigMap>,
    cache: Arc<ReflectorCache>,
    locks: Arc<SpaceLocks>,
    leader: Arc<LeaderRuntime>,
}

/// The per-Space operation locks.
///
/// Entries hold only a weak reference to their mutex, so a Space that is not
/// currently being served leaves nothing behind; the next acquisition prunes
/// the entries whose guard was released. This keeps a long-running Supervisor
/// from accumulating one map entry per Space it has ever touched.
#[derive(Default)]
struct SpaceLocks {
    locks: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl SpaceLocks {
    async fn lock(&self, key: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().expect("Supervisor lock map");
            locks.retain(|_, lock| lock.strong_count() > 0);
            match locks.get(key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(tokio::sync::Mutex::new(()));
                    locks.insert(key.to_owned(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.locks.lock().expect("Supervisor lock map").len()
    }
}

impl Supervisor {
    /// Builds a Supervisor over an injected Kubernetes client.
    #[must_use]
    pub fn new(client: Client, config: Config) -> Self {
        Self::with_unix_clock(client, config, Arc::new(unix_now))
    }

    /// Builds a Supervisor with an injectable Unix-second clock for tests.
    #[must_use]
    pub fn with_unix_clock(
        client: Client,
        config: Config,
        unix_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self::with_clients_and_clock(client.clone(), client, config, unix_clock)
    }

    /// Builds a Supervisor with separate authoritative and reflector clients.
    ///
    /// The main binary gives `client` bounded connect, read, and write timeouts
    /// so an issued write cannot stay in flight forever, while
    /// `reflector_client` keeps its read timeout unset so idle watch streams
    /// survive (the reflector bounds its own list and watch-open requests).
    #[must_use]
    pub fn with_reflector_client(client: Client, reflector_client: Client, config: Config) -> Self {
        Self::with_clients_and_clock(client, reflector_client, config, Arc::new(unix_now))
    }

    fn with_clients_and_clock(
        client: Client,
        reflector_client: Client,
        config: Config,
        unix_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        let cache = Arc::new(ReflectorCache::new(reflector_client, config.namespace()));
        let pods = Api::namespaced(client.clone(), config.namespace());
        let pvcs = Api::namespaced(client.clone(), config.namespace());
        let secrets = Api::namespaced(client.clone(), config.namespace());
        let jobs = Api::namespaced(client.clone(), config.namespace());
        let config_maps = Api::namespaced(client.clone(), config.namespace());
        let leader = Arc::new(LeaderRuntime::new(client, &config));
        Self {
            config,
            unix_clock,
            pods,
            pvcs,
            secrets,
            jobs,
            config_maps,
            cache,
            locks: Arc::new(SpaceLocks::default()),
            leader,
        }
    }

    /// Returns the deployment domain derived from the default public Host.
    #[must_use]
    pub fn public_base(&self) -> Option<&str> {
        self.config.public_base()
    }

    /// Starts the Pod and Job reflectors without waiting for their initial sync.
    pub fn start_cache(&self) {
        self.cache.start();
    }

    /// Stops the Pod and Job reflectors.
    pub fn stop_cache(&self) {
        self.cache.stop();
    }

    /// Returns whether both reflectors completed their initial list.
    #[must_use]
    pub fn cache_synced(&self) -> bool {
        self.cache.is_synced()
    }

    /// Waits until both reflectors completed their initial list.
    ///
    /// Mutating operations use this as their sync barrier. The HA layer uses it
    /// before it reports a newly elected leader as ready.
    pub async fn wait_cache_synced(&self) {
        self.cache.wait_synced().await;
    }

    /// Restarts the reflectors for a fresh list-watch sync.
    ///
    /// A promoted Standby calls this after it acquires the Lease so its first
    /// decision cannot be based on the previous Leader's stale watch view.
    pub async fn resync_cache(&self) {
        self.cache.resync().await;
    }

    /// Returns whether this replica participates in Leader election.
    #[must_use]
    pub fn leader_election_enabled(&self) -> bool {
        self.leader.enabled()
    }

    /// Returns whether this replica is a ready Leader.
    #[must_use]
    pub fn is_ready_leader(&self) -> bool {
        self.leader.is_ready_leader()
    }

    /// Returns whether this replica is draining for shutdown.
    #[must_use]
    pub fn is_draining(&self) -> bool {
        self.leader.draining()
    }

    /// Marks this replica as draining: `/readyz` returns 503 and new requests
    /// are refused while in-flight work completes.
    pub fn begin_draining(&self) {
        self.leader.begin_draining();
    }

    /// Returns the Leader election runtime.
    #[must_use]
    pub fn leader(&self) -> &LeaderRuntime {
        &self.leader
    }

    /// Fails closed unless this replica is the live, ready Leader.
    pub(crate) fn assert_live(&self) -> Result<(), Error> {
        self.leader.assert_live()
    }

    /// Runs one mutation against the current Leader generation.
    ///
    /// Dropping the future on generation loss stops every later write step and
    /// returns a retryable 503; the generation token is absent in
    /// single-replica mode, so the future simply runs to completion.
    async fn run_live<'a, T>(
        &'a self,
        future: std::pin::Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>,
    ) -> Result<T, Error> {
        match self.leader.generation_token() {
            Some(token) => {
                tokio::select! {
                    result = future => result,
                    _ = token.cancelled() => Err(Error::NotLeader),
                }
            }
            None => future.await,
        }
    }

    /// Starts Leader election and the per-generation promotion and reconciliation work.
    ///
    /// Only call this when [`Self::leader_election_enabled`] is true.
    #[must_use]
    pub fn start_leader(self: &Arc<Self>) -> LeaderTasks {
        let election = self.leader.start_election();
        let supervisor = Arc::clone(self);
        let coordinator = tokio::spawn(async move { supervisor.run_leader_work().await });
        LeaderTasks::new(election, coordinator)
    }

    /// Promotes each acquired generation only after a fresh Reflector resync,
    /// then runs the legacy scan and periodic reconciliation while it is live.
    async fn run_leader_work(self: Arc<Self>) {
        let mut last_generation = 0_u64;
        loop {
            let Some((generation, token)) = self.leader.wait_for_promotion(last_generation).await
            else {
                return;
            };
            last_generation = generation;
            let started = tokio::time::Instant::now();
            tokio::select! {
                _ = token.cancelled() => {
                    tracing::warn!(
                        target: "neha::supervisor",
                        event = "supervisor.leader_promotion_aborted",
                        generation,
                        "the promoted generation was lost during the Reflector resync"
                    );
                    continue;
                }
                _ = self.resync_cache() => {}
            }
            let sync_millis = started.elapsed().as_millis();
            if !self.leader.mark_ready(generation) {
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.leader_promotion_aborted",
                    generation,
                    sync_millis,
                    "the promoted generation was lost before it became ready"
                );
                continue;
            }
            tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.leader_ready",
                generation,
                reflector_sync_ms = sync_millis,
                "the new Leader completed its Reflector resync"
            );
            self.run_leader_cycle(&token).await;
        }
    }

    /// Runs the per-Leader-generation legacy scan and periodic label reconciliation.
    async fn run_leader_cycle(&self, token: &tokio_util::sync::CancellationToken) {
        let mut ticker = tokio::time::interval(Duration::from_secs(RECONCILE_INTERVAL_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut legacy_done = false;
        loop {
            if token.is_cancelled() {
                return;
            }
            tokio::select! {
                _ = token.cancelled() => return,
                _ = ticker.tick() => {}
            }
            if !legacy_done {
                let started = tokio::time::Instant::now();
                match self.reconcile_legacy_once().await {
                    Ok(()) => {
                        legacy_done = true;
                        tracing::info!(
                            target: "neha::supervisor",
                            event = "supervisor.legacy_scan_completed",
                            elapsed_ms = started.elapsed().as_millis(),
                            "the new Leader completed its legacy reconciliation scan"
                        );
                    }
                    Err(Error::NotLeader) => return,
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::supervisor",
                            event = "supervisor.legacy_scan_failed",
                            error = %error,
                            "the legacy reconciliation scan failed; retrying on the next cycle"
                        );
                        continue;
                    }
                }
            }
            if let Err(error) = self.reconcile_namespace().await {
                if matches!(error, Error::NotLeader) {
                    return;
                }
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.reconcile_failed",
                    error = %error,
                    "Supervisor namespace reconciliation failed"
                );
            }
        }
    }

    /// Bounds the reflector sync barrier to one request budget.
    ///
    /// A Leader only serves mutations after its cache synced, so this is a
    /// failure path: if the API server cannot even list the namespace, the
    /// request returns a retryable 503 instead of holding its capacity permit
    /// until the operational readiness gate notices.
    async fn wait_cache_before_mutation(&self) -> Result<(), Error> {
        tokio::time::timeout(REQUEST_BUDGET, self.cache.wait_synced())
            .await
            .map_err(|_| Error::PreparationTimeout)
    }

    /// Creates or ensures a Worker's PVC and token Secret without starting a Pod.
    pub async fn create_worker(
        &self,
        request: CreateWorkerRequest,
        epoch: u64,
    ) -> Result<CreateWorkerResponse, Error> {
        self.run_live(Box::pin(self.create_worker_live(request, epoch)))
            .await
    }

    async fn create_worker_live(
        &self,
        request: CreateWorkerRequest,
        epoch: u64,
    ) -> Result<CreateWorkerResponse, Error> {
        self.assert_live()?;
        let _guard = self.lock_space(request.space_id.as_deref()).await;
        let computer = request.computer.as_str();
        let space_id = request.space_id.as_deref();
        let image = request
            .image
            .as_deref()
            .unwrap_or(self.config.worker_image());
        if let Some(space_id) = space_id {
            self.ensure_space_not_purged(space_id).await?;
        }
        let pvc = self
            .ensure_worker_pvc(
                computer,
                space_id,
                image,
                request.public_host.as_deref(),
                epoch,
            )
            .await?;
        self.ensure_token_secret(computer, space_id, &request.token, epoch, &pvc)
            .await?;
        Ok(CreateWorkerResponse {
            container: pod_name(computer),
        })
    }

    /// Starts a Worker, adopting a running Pod or recreating a stopped one.
    ///
    /// A running Pod is adopted even when its image predates the requested
    /// `NEHA_WORKER_IMAGE`: the Worker keeps its live state until it idle-stops
    /// or is reset, and the next cold start uses the new image.
    pub async fn start_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<(), Error> {
        self.run_live(Box::pin(self.start_worker_live(computer, space_id, epoch)))
            .await
    }

    async fn start_worker_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<(), Error> {
        let request_started = tokio::time::Instant::now();
        self.assert_live()?;
        self.wait_cache_before_mutation().await?;
        let _guard = self.lock_space(space_id).await;
        self.reject_purged_worker(computer, space_id).await?;
        let pvc = self.prepare_worker(computer, space_id, epoch).await?;
        let actual_space = pvc_space(&pvc);
        let pod = self
            .pods
            .get_opt(&pod_name(computer))
            .await
            .map_err(backend_error)?;
        let job = self
            .current_reset_job(computer, actual_space.as_deref(), &pvc)
            .await?;
        let pvc = self
            .resolve_pvc_intents(
                computer,
                actual_space.as_deref(),
                &pvc,
                pod.as_ref(),
                job.as_ref(),
            )
            .await?;
        let (reset_state, pvc, interrupted) = self
            .reconcile_reset_state(computer, actual_space.as_deref(), &pvc)
            .await?;
        match reset_state {
            ResetState::Running => {
                return Err(Error::Conflict(
                    "a reset Job has not completed for this Worker".to_owned(),
                ));
            }
            ResetState::Failed => {
                return Err(Error::Conflict(if interrupted {
                    "the reset was interrupted; reset again".to_owned()
                } else {
                    "the last reset failed; reset again".to_owned()
                }));
            }
            ResetState::None | ResetState::Complete => {}
        }
        let (restore_state, pvc) = self
            .reconcile_restore_state(computer, actual_space.as_deref(), &pvc)
            .await?;
        match restore_state {
            TransferState::Running => {
                return Err(Error::Conflict(
                    "a restore Job has not completed for this Worker".to_owned(),
                ));
            }
            TransferState::Failed => {
                return Err(Error::Conflict(
                    "the last restore failed; delete and restore again".to_owned(),
                ));
            }
            TransferState::Complete | TransferState::None => {}
        }
        let reset_jobs = self.jobs_using_pvc(computer).await?;
        if reset_jobs
            .iter()
            .any(|job| !is_owned_worker_job(job, computer, actual_space.as_deref()))
        {
            return Err(Error::Conflict(
                "an unowned Job occupies this Worker's Workspace".to_owned(),
            ));
        }
        let initial_terminal_job_uids = terminal_job_uids(&reset_jobs);
        if self
            .occupying_pods(computer, &initial_terminal_job_uids)
            .await?
            .iter()
            .any(|pod| pod.name_any() != pod_name(computer))
        {
            return Err(Error::Conflict(
                "another Pod occupies this Worker's Workspace".to_owned(),
            ));
        }
        for job in reset_jobs
            .iter()
            .filter(|job| job_is_complete(job) || job_is_failed(job))
        {
            self.delete_terminal_owned_job(
                computer,
                actual_space.as_deref(),
                epoch,
                &pvc,
                job,
                request_started,
            )
            .await?;
        }
        let reset_jobs = self.jobs_using_pvc(computer).await?;
        if reset_jobs
            .iter()
            .any(|job| !is_owned_worker_job(job, computer, actual_space.as_deref()))
        {
            return Err(Error::Conflict(
                "an unowned Job occupies this Worker's Workspace".to_owned(),
            ));
        }
        if let Some(error) = active_job_conflict(&reset_jobs) {
            return Err(error);
        }
        let initial_terminal_job_uids = terminal_job_uids(&reset_jobs);
        if self
            .occupying_pods(computer, &initial_terminal_job_uids)
            .await?
            .iter()
            .any(|pod| pod.name_any() != pod_name(computer))
        {
            return Err(Error::Conflict(
                "another Pod occupies this Worker's Workspace".to_owned(),
            ));
        }
        if pvc_has_transfer_label(&pvc)
            && let Err(error) = self
                .clear_transfer_label_when_idle(computer, actual_space.as_deref())
                .await
        {
            if matches!(error, Error::NotLeader) {
                return Err(error);
            }
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer_label_cleanup_failed",
                computer,
                space = actual_space.as_deref().unwrap_or_default(),
                %error,
                "cannot remove the transfer index label during start"
            );
        }
        let image = pvc
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(IMAGE_ANNOTATION))
            .cloned()
            .unwrap_or_else(|| self.config.worker_image().to_owned());
        let public_host = pvc
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(PUBLIC_HOST_ANNOTATION))
            .cloned()
            .or_else(|| self.config.public_host().map(str::to_owned));

        match self
            .pods
            .get_opt(&pod_name(computer))
            .await
            .map_err(backend_error)?
        {
            Some(pod) if pod.metadata.deletion_timestamp.is_some() => {
                return Err(Error::Conflict("previous Pod still terminating".to_owned()));
            }
            Some(pod) => {
                validate_pod_owner(&pod, computer, actual_space.as_deref())?;
                if pod_takeoverable(&pod, &image) && pod_uses_pvc(&pod, &pvc_name(computer)) {
                    log_pod_takeover(&pod, computer, &image);
                    return Ok(());
                }
                self.delete_pod_and_wait(
                    computer,
                    actual_space.as_deref(),
                    epoch,
                    &pvc,
                    &pod,
                    request_started,
                )
                .await?;
            }
            None => {}
        }

        self.verify_worker_epoch(computer, actual_space.as_deref(), epoch, &pvc)
            .await?;
        let pod = self.worker_pod(
            computer,
            actual_space.as_deref(),
            &image,
            public_host.as_deref(),
        );
        let pvc = self
            .set_pvc_intent(computer, &pvc, START_INTENT_ANNOTATION, None)
            .await?;
        self.assert_live()?;
        match self.pods.create(&PostParams::default(), &pod).await {
            Ok(_) => {
                self.clear_pvc_intent(computer, &pvc, START_INTENT_ANNOTATION)
                    .await?;
                Ok(())
            }
            Err(error) if is_conflict(&error) => {
                let existing = self
                    .pods
                    .get_opt(&pod_name(computer))
                    .await
                    .map_err(backend_error)?
                    .ok_or_else(|| {
                        Error::Conflict("the Worker Pod changed during startup".to_owned())
                    })?;
                validate_pod_owner(&existing, computer, actual_space.as_deref())?;
                if pod_takeoverable(&existing, &image)
                    && pod_uses_pvc(&existing, &pvc_name(computer))
                {
                    log_pod_takeover(&existing, computer, &image);
                    self.clear_pvc_intent(computer, &pvc, START_INTENT_ANNOTATION)
                        .await?;
                    Ok(())
                } else {
                    Err(Error::Conflict(
                        "the Worker Pod changed during startup".to_owned(),
                    ))
                }
            }
            Err(error) => Err(backend_error(error)),
        }
    }

    /// Stops a Worker Pod while preserving its PVC and durable epoch.
    pub async fn stop_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<(), Error> {
        self.run_live(Box::pin(self.stop_worker_live(computer, space_id, epoch)))
            .await
    }

    async fn stop_worker_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<(), Error> {
        self.assert_live()?;
        let _guard = self.lock_space(space_id).await;
        let pvc = match self.prepare_worker(computer, space_id, epoch).await {
            Ok(pvc) => pvc,
            Err(Error::NotFound(_)) => {
                // A stop for a Worker that was never provisioned still passes
                // the tombstone and epoch fences before the missing Worker
                // becomes a 404. The epoch check is read-only: it must never
                // create the Space's epoch ConfigMap.
                if let Some(space_id) = space_id {
                    // Stopping a purged Space is an idempotent success like
                    // deleting it; its tombstone keeps a higher epoch than a
                    // delayed stop, so fencing first would turn a harmless
                    // retry into a conflict.
                    if self.space_is_purged(space_id).await? {
                        return Ok(());
                    }
                    self.reject_purged_worker(computer, Some(space_id)).await?;
                    self.check_space_epoch_if_present(space_id, epoch).await?;
                }
                return Err(Error::NotFound("the Worker does not exist".to_owned()));
            }
            Err(error) => return Err(error),
        };
        let actual_space = pvc_space(&pvc);
        let pod = self
            .pods
            .get_opt(&pod_name(computer))
            .await
            .map_err(backend_error)?;
        let job = self
            .current_reset_job(computer, actual_space.as_deref(), &pvc)
            .await?;
        let pvc = self
            .resolve_pvc_intents(
                computer,
                actual_space.as_deref(),
                &pvc,
                pod.as_ref(),
                job.as_ref(),
            )
            .await?;
        if let Some(pod) = pod {
            validate_pod_owner(&pod, computer, actual_space.as_deref())?;
            let supervisor = self.clone();
            let pvc_for_delete = pvc.clone();
            let space = actual_space.clone();
            delete_observed_retry(&self.pods, &pod, self, move |current: &Pod| {
                let current = current.clone();
                let supervisor = supervisor.clone();
                let pvc = pvc_for_delete.clone();
                let space = space.clone();
                async move {
                    validate_pod_owner(&current, computer, space.as_deref())?;
                    supervisor
                        .verify_worker_epoch(computer, space.as_deref(), epoch, &pvc)
                        .await
                }
            })
            .await?;
            self.clear_pvc_intent(computer, &pvc, START_INTENT_ANNOTATION)
                .await?;
        }
        Ok(())
    }

    /// Creates a one-shot Job that clears every entry below `/workspace`.
    pub async fn reset_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<u64, Error> {
        self.run_live(Box::pin(self.reset_worker_live(computer, space_id, epoch)))
            .await
    }

    async fn reset_worker_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<u64, Error> {
        let request_started = tokio::time::Instant::now();
        self.assert_live()?;
        self.wait_cache_before_mutation().await?;
        let _guard = self.lock_space(space_id).await;
        self.reject_purged_worker(computer, space_id).await?;
        if let Some(space_id) = space_id {
            self.check_space_epoch_if_present(space_id, epoch).await?;
        }
        let pvc = self.prepare_worker(computer, space_id, epoch).await?;
        let actual_space = pvc_space(&pvc);
        let pod = self
            .pods
            .get_opt(&pod_name(computer))
            .await
            .map_err(backend_error)?;
        let job = self
            .current_reset_job(computer, actual_space.as_deref(), &pvc)
            .await?;
        let pvc = self
            .resolve_pvc_intents(
                computer,
                actual_space.as_deref(),
                &pvc,
                pod.as_ref(),
                job.as_ref(),
            )
            .await?;
        let (restore_state, pvc) = self
            .reconcile_restore_state(computer, actual_space.as_deref(), &pvc)
            .await?;
        match restore_state {
            TransferState::Running => {
                return Err(Error::Conflict(
                    "a restore Job has not completed for this Worker".to_owned(),
                ));
            }
            TransferState::Failed => {
                return Err(Error::Conflict(
                    "the last restore failed; delete and restore again".to_owned(),
                ));
            }
            TransferState::Complete | TransferState::None => {}
        }
        let reset_jobs = self.jobs_using_pvc(computer).await?;
        if reset_jobs
            .iter()
            .any(|job| !is_owned_worker_job(job, computer, actual_space.as_deref()))
        {
            return Err(Error::Conflict(
                "an unowned Job occupies this Worker's Workspace".to_owned(),
            ));
        }
        let initial_terminal_job_uids = terminal_job_uids(&reset_jobs);
        if !self
            .occupying_pods(computer, &initial_terminal_job_uids)
            .await?
            .is_empty()
        {
            return Err(Error::Conflict(
                "a Pod still exists or is terminating".to_owned(),
            ));
        }
        if let Some(error) = active_job_conflict(&reset_jobs) {
            return Err(error);
        }
        let recorded = pvc_reset_state(&pvc)?;
        let current_job = self
            .current_reset_job(computer, actual_space.as_deref(), &pvc)
            .await?;
        let retry_unknown = recorded == Some(ResetState::Running) && current_job.is_none();
        for job in reset_jobs
            .iter()
            .filter(|job| job_is_complete(job) || job_is_failed(job))
        {
            self.delete_terminal_owned_job(
                computer,
                actual_space.as_deref(),
                epoch,
                &pvc,
                job,
                request_started,
            )
            .await?;
        }
        let reset_jobs = self.jobs_using_pvc(computer).await?;
        if reset_jobs
            .iter()
            .any(|job| !is_owned_worker_job(job, computer, actual_space.as_deref()))
        {
            return Err(Error::Conflict(
                "an unowned Job occupies this Worker's Workspace".to_owned(),
            ));
        }
        if let Some(error) = active_job_conflict(&reset_jobs) {
            return Err(error);
        }
        let terminal_job_uids = terminal_job_uids(&reset_jobs);
        if !self
            .occupying_pods(computer, &terminal_job_uids)
            .await?
            .is_empty()
        {
            return Err(Error::Conflict(
                "a Pod still occupies this Worker's Workspace".to_owned(),
            ));
        }
        if pvc_has_transfer_label(&pvc)
            && let Err(error) = self
                .clear_transfer_label_when_idle(computer, actual_space.as_deref())
                .await
        {
            if matches!(error, Error::NotLeader) {
                return Err(error);
            }
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer_label_cleanup_failed",
                computer,
                space = actual_space.as_deref().unwrap_or_default(),
                %error,
                "cannot remove the transfer index label during reset"
            );
        }
        let pvc = if retry_unknown {
            self.update_pvc_reset_state(computer, &pvc, ResetState::Running, None)
                .await?
        } else {
            self.begin_reset(computer, &pvc).await?
        };
        self.verify_worker_epoch(computer, actual_space.as_deref(), epoch, &pvc)
            .await?;
        let generation = pvc_reset_generation(&pvc)?;
        let job = self.cleanup_job(computer, actual_space.as_deref(), generation);
        let pvc = self
            .set_pvc_intent(computer, &pvc, RESET_INTENT_ANNOTATION, Some(generation))
            .await?;
        self.create_reset_job(computer, actual_space.as_deref(), &pvc, &job)
            .await?;
        self.clear_pvc_intent(computer, &pvc, RESET_INTENT_ANNOTATION)
            .await?;
        Ok(generation)
    }

    /// Returns the current reset state without requiring an epoch.
    pub async fn reset_status(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<ResetStatusResponse, Error> {
        tokio::time::timeout(REQUEST_BUDGET, self.reset_status_live(computer, space_id))
            .await
            .map_err(|_| Error::RequestTimeout)?
    }

    async fn reset_status_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<ResetStatusResponse, Error> {
        let _guard = self.lock_space(space_id).await;
        let pvc = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
            if is_not_found(&error) {
                Error::NotFound("the Worker does not exist".to_owned())
            } else {
                backend_error(error)
            }
        })?;
        validate_pvc_owner(&pvc, computer, space_id)?;
        let actual_space = pvc_space(&pvc);
        let recorded = pvc_reset_state(&pvc)?;
        let job = self
            .current_reset_job(computer, actual_space.as_deref(), &pvc)
            .await?;
        let state = if job.as_ref().is_some_and(job_is_active) {
            ResetState::Running
        } else if job.as_ref().is_some_and(job_is_complete) {
            ResetState::Complete
        } else if job.as_ref().is_some_and(job_is_failed) {
            ResetState::Failed
        } else {
            match recorded {
                Some(ResetState::Running) => ResetState::Failed,
                Some(state) => state,
                None => ResetState::None,
            }
        };
        Ok(ResetStatusResponse {
            state,
            generation: pvc_reset_generation(&pvc)?,
        })
    }

    /// Starts an asynchronous archive Job for one stopped Worker.
    pub async fn archive_worker(
        &self,
        computer: &str,
        epoch: u64,
        request: ArchiveRequest,
    ) -> Result<u64, Error> {
        self.run_live(Box::pin(self.archive_worker_live(computer, epoch, request)))
            .await
    }

    async fn archive_worker_live(
        &self,
        computer: &str,
        epoch: u64,
        request: ArchiveRequest,
    ) -> Result<u64, Error> {
        let request_started = tokio::time::Instant::now();
        self.assert_live()?;
        self.wait_cache_before_mutation().await?;
        let space_id = request.space_id.as_deref();
        let _guard = self.lock_space(space_id).await;
        self.reject_purged_worker(computer, space_id).await?;
        if let Some(space_id) = space_id {
            self.check_space_epoch_if_present(space_id, epoch).await?;
        }
        let pvc = self.prepare_worker(computer, space_id, epoch).await?;
        let actual_space = pvc_space(&pvc);
        let generation = request.generation;
        let recorded = pvc_transfer_generation(&pvc, TransferKind::Archive)?;
        if generation < recorded {
            return Err(Error::Conflict(format!(
                "archive generation {generation} is older than the recorded generation {recorded}"
            )));
        }
        let headers =
            transfer::encode_transfer_headers(&request.headers).map_err(Error::BadRequest)?;
        let mut repair = false;
        if recorded > 0 && generation == recorded {
            let pvc = self.ensure_pvc_transfer_label(computer, &pvc).await?;
            if let Some(job) = self
                .current_transfer_job(
                    computer,
                    actual_space.as_deref(),
                    &pvc,
                    TransferKind::Archive,
                )
                .await?
            {
                let xfer_name = transfer::transfer_secret_name(computer, generation);
                if job_is_failed(&job) || job_is_complete(&job) {
                    self.reconcile_delete_transfer_secret(
                        computer,
                        actual_space.as_deref(),
                        generation,
                    )
                    .await?;
                } else if self
                    .secrets
                    .get_opt(&xfer_name)
                    .await
                    .map_err(backend_error)?
                    .is_none()
                {
                    let secret = self.transfer_secret_object(
                        computer,
                        actual_space.as_deref(),
                        generation,
                        &request.url,
                        &headers,
                    );
                    self.ensure_transfer_secret(
                        computer,
                        actual_space.as_deref(),
                        epoch,
                        &pvc,
                        &secret,
                    )
                    .await?;
                }
                return Ok(generation);
            }
            repair = true;
        }
        let pod = self
            .pods
            .get_opt(&pod_name(computer))
            .await
            .map_err(backend_error)?;
        let reset_job = self
            .current_reset_job(computer, actual_space.as_deref(), &pvc)
            .await?;
        let pvc = self
            .resolve_pvc_intents_with(
                computer,
                actual_space.as_deref(),
                &pvc,
                pod.as_ref(),
                reset_job.as_ref(),
                repair.then_some(TransferKind::Archive),
            )
            .await?;
        if let Some(pod) = &pod {
            validate_pod_owner(pod, computer, actual_space.as_deref())?;
            return Err(Error::Conflict(
                "the Worker Pod still occupies this Worker's Workspace".to_owned(),
            ));
        }
        let (reset_state, pvc, interrupted) = self
            .reconcile_reset_state(computer, actual_space.as_deref(), &pvc)
            .await?;
        match reset_state {
            ResetState::Running => {
                return Err(Error::Conflict(
                    "a reset Job has not completed for this Worker".to_owned(),
                ));
            }
            ResetState::Failed => {
                return Err(Error::Conflict(if interrupted {
                    "the reset was interrupted; reset again".to_owned()
                } else {
                    "the last reset failed; reset again".to_owned()
                }));
            }
            ResetState::None | ResetState::Complete => {}
        }
        let (restore_state, pvc) = self
            .reconcile_restore_state(computer, actual_space.as_deref(), &pvc)
            .await?;
        match restore_state {
            TransferState::Running => {
                return Err(Error::Conflict(
                    "a restore Job has not completed for this Worker".to_owned(),
                ));
            }
            TransferState::Failed => {
                return Err(Error::Conflict(
                    "the last restore failed; delete and restore again".to_owned(),
                ));
            }
            TransferState::Complete | TransferState::None => {}
        }
        let jobs = self.jobs_using_pvc(computer).await?;
        if jobs
            .iter()
            .any(|job| !is_owned_worker_job(job, computer, actual_space.as_deref()))
        {
            return Err(Error::Conflict(
                "an unowned Job occupies this Worker's Workspace".to_owned(),
            ));
        }
        if let Some(error) = active_job_conflict(&jobs) {
            return Err(error);
        }
        let initial_terminal_job_uids = terminal_job_uids(&jobs);
        if !self
            .occupying_pods(computer, &initial_terminal_job_uids)
            .await?
            .is_empty()
        {
            return Err(Error::Conflict(
                "another Pod occupies this Worker's Workspace".to_owned(),
            ));
        }
        for job in jobs
            .iter()
            .filter(|job| job_is_complete(job) || job_is_failed(job))
        {
            self.delete_terminal_owned_job(
                computer,
                actual_space.as_deref(),
                epoch,
                &pvc,
                job,
                request_started,
            )
            .await?;
        }
        let jobs = self.jobs_using_pvc(computer).await?;
        if jobs
            .iter()
            .any(|job| !is_owned_worker_job(job, computer, actual_space.as_deref()))
        {
            return Err(Error::Conflict(
                "an unowned Job occupies this Worker's Workspace".to_owned(),
            ));
        }
        if let Some(error) = active_job_conflict(&jobs) {
            return Err(error);
        }
        let terminal_job_uids = terminal_job_uids(&jobs);
        if !self
            .occupying_pods(computer, &terminal_job_uids)
            .await?
            .is_empty()
        {
            return Err(Error::Conflict(
                "another Pod occupies this Worker's Workspace".to_owned(),
            ));
        }
        self.verify_worker_epoch(computer, actual_space.as_deref(), epoch, &pvc)
            .await?;
        // A silent Worker that stopped before an upgrade still carries an old
        // `neha.image`, but the archive subcommand exists only in the current
        // Worker image. The archive Job therefore uses the configured image;
        // the PVC annotation and later Worker starts keep their existing
        // semantics.
        let image = self.config.worker_image().to_owned();
        let pvc = if repair {
            pvc
        } else {
            self.update_pvc_transfer_generation(computer, &pvc, TransferKind::Archive, generation)
                .await?
        };
        self.delete_stale_transfer_secrets(computer, actual_space.as_deref(), epoch, &pvc, None)
            .await?;
        let pvc = self
            .set_pvc_intent(computer, &pvc, ARCHIVE_INTENT_ANNOTATION, Some(generation))
            .await?;
        let secret = self.transfer_secret_object(
            computer,
            actual_space.as_deref(),
            generation,
            &request.url,
            &headers,
        );
        self.ensure_transfer_secret(computer, actual_space.as_deref(), epoch, &pvc, &secret)
            .await?;
        let job = self.transfer_job(
            TransferKind::Archive,
            computer,
            actual_space.as_deref(),
            &image,
            generation,
            None,
        );
        self.create_transfer_job(computer, actual_space.as_deref(), epoch, &pvc, &job)
            .await?;
        self.clear_pvc_intent(computer, &pvc, ARCHIVE_INTENT_ANNOTATION)
            .await?;
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.archive_started",
            computer,
            space = actual_space.as_deref().unwrap_or_default(),
            generation,
            "Supervisor started a Workspace archive Job"
        );
        Ok(generation)
    }

    /// Returns the archive state for one Worker without requiring an epoch.
    pub async fn archive_status(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<ArchiveStatusResponse, Error> {
        tokio::time::timeout(REQUEST_BUDGET, self.archive_status_live(computer, space_id))
            .await
            .map_err(|_| Error::RequestTimeout)?
    }

    async fn archive_status_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<ArchiveStatusResponse, Error> {
        let _guard = self.lock_space(space_id).await;
        let pvc = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
            if is_not_found(&error) {
                Error::NotFound("the Worker does not exist".to_owned())
            } else {
                backend_error(error)
            }
        })?;
        validate_pvc_owner(&pvc, computer, space_id)?;
        let actual_space = pvc_space(&pvc);
        let generation = pvc_transfer_generation(&pvc, TransferKind::Archive)?;
        if generation == 0 {
            return Ok(ArchiveStatusResponse {
                state: TransferState::None,
                generation: 0,
                sha256: None,
                bytes: None,
            });
        }
        let job = self
            .current_transfer_job(
                computer,
                actual_space.as_deref(),
                &pvc,
                TransferKind::Archive,
            )
            .await?;
        let (state, sha256, bytes, terminal) = match job {
            None => (
                TransferState::Failed,
                None,
                None,
                !pvc_has_intent(&pvc, TransferKind::Archive),
            ),
            Some(job) if job_is_failed(&job) => (TransferState::Failed, None, None, true),
            Some(job) if !job_is_complete(&job) => (TransferState::Running, None, None, false),
            Some(job) => {
                let metadata = match self.transfer_pod(&job, computer).await? {
                    Some(pod) => transfer::archive_pod_metadata(&pod),
                    None => None,
                };
                match metadata {
                    Some(metadata) => (
                        TransferState::Complete,
                        Some(metadata.sha256),
                        Some(metadata.bytes),
                        true,
                    ),
                    None => (TransferState::Failed, None, None, true),
                }
            }
        };
        if terminal
            && let Err(error) = self
                .reconcile_delete_transfer_secret(computer, actual_space.as_deref(), generation)
                .await
        {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer_secret_cleanup_failed",
                computer,
                space = actual_space.as_deref().unwrap_or_default(),
                generation,
                %error,
                "cannot delete a terminal archive Secret"
            );
        }
        Ok(ArchiveStatusResponse {
            state,
            generation,
            sha256,
            bytes,
        })
    }

    /// Creates a fresh PVC and starts an asynchronous restore Job.
    pub async fn restore_worker(
        &self,
        computer: &str,
        epoch: u64,
        request: RestoreRequest,
    ) -> Result<u64, Error> {
        self.run_live(Box::pin(self.restore_worker_live(computer, epoch, request)))
            .await
    }

    async fn restore_worker_live(
        &self,
        computer: &str,
        epoch: u64,
        request: RestoreRequest,
    ) -> Result<u64, Error> {
        self.assert_live()?;
        self.wait_cache_before_mutation().await?;
        let space_id = request.space_id.as_deref();
        let _guard = self.lock_space(space_id).await;
        self.reject_purged_worker(computer, space_id).await?;
        if let Some(space_id) = space_id {
            self.check_space_epoch_if_present(space_id, epoch).await?;
        }
        let generation = request.generation;
        let image = request
            .image
            .as_deref()
            .map(str::trim)
            .filter(|image| !image.is_empty())
            .unwrap_or_else(|| self.config.worker_image())
            .to_owned();
        let repaired_pvc = if let Some(pvc) = self
            .pvcs
            .get_opt(&pvc_name(computer))
            .await
            .map_err(backend_error)?
        {
            validate_pvc_owner(&pvc, computer, space_id)?;
            ensure_epoch_not_regressed(pvc_epoch(&pvc)?, epoch)?;
            let recorded = pvc_transfer_generation(&pvc, TransferKind::Restore)?;
            if recorded != generation {
                return Err(Error::Conflict(if recorded > 0 {
                    "a different restore generation is already recorded for this Computer"
                        .to_owned()
                } else {
                    "a Worker PVC already exists for this Computer".to_owned()
                }));
            }
            let pvc = self.prepare_worker(computer, space_id, epoch).await?;
            if pvc_transfer_generation(&pvc, TransferKind::Restore)? != generation {
                return Err(Error::Conflict(
                    "the restore generation changed during the request".to_owned(),
                ));
            }
            let actual_space = pvc_space(&pvc);
            if let Some(job) = self
                .current_transfer_job(
                    computer,
                    actual_space.as_deref(),
                    &pvc,
                    TransferKind::Restore,
                )
                .await?
            {
                let pvc = self.ensure_pvc_transfer_label(computer, &pvc).await?;
                let actual_space = pvc_space(&pvc);
                if job_is_failed(&job) || job_is_complete(&job) {
                    self.reconcile_delete_transfer_secret(
                        computer,
                        actual_space.as_deref(),
                        generation,
                    )
                    .await?;
                } else {
                    let xfer_name = transfer::transfer_secret_name(computer, generation);
                    if self
                        .secrets
                        .get_opt(&xfer_name)
                        .await
                        .map_err(backend_error)?
                        .is_none()
                    {
                        let headers = transfer::encode_transfer_headers(&request.download_headers)
                            .map_err(Error::BadRequest)?;
                        let secret = self.transfer_secret_object(
                            computer,
                            actual_space.as_deref(),
                            generation,
                            &request.download_url,
                            &headers,
                        );
                        self.ensure_transfer_secret(
                            computer,
                            actual_space.as_deref(),
                            epoch,
                            &pvc,
                            &secret,
                        )
                        .await?;
                    }
                    if self
                        .secrets
                        .get_opt(&secret_name(computer))
                        .await
                        .map_err(backend_error)?
                        .is_none()
                    {
                        self.ensure_token_secret(
                            computer,
                            actual_space.as_deref(),
                            &request.token,
                            epoch,
                            &pvc,
                        )
                        .await?;
                    }
                }
                return Ok(generation);
            }
            // A same-generation retry without its Job must honor the durable
            // restore state: a completed restore never re-runs its Job over a
            // live Worker's new writes, and a failed restore needs an explicit
            // delete before another attempt. Running (interrupted) restores
            // and a legacy PVC carrying a restore intent keep the crash-repair
            // path; a legacy PVC without either was already restored.
            match (
                pvc_restore_state(&pvc)?,
                pvc_has_intent(&pvc, TransferKind::Restore),
            ) {
                (Some(TransferState::Complete), _) | (None | Some(TransferState::None), false) => {
                    return Ok(generation);
                }
                (Some(TransferState::Failed), _) => {
                    return Err(Error::Conflict(
                        "the last restore failed; delete and restore again".to_owned(),
                    ));
                }
                (Some(TransferState::Running), _) | (None | Some(TransferState::None), true) => {}
            }
            let pvc = self.ensure_pvc_transfer_label(computer, &pvc).await?;
            let actual_space = pvc_space(&pvc);
            if let Some(pod) = self
                .pods
                .get_opt(&pod_name(computer))
                .await
                .map_err(backend_error)?
            {
                validate_pod_owner(&pod, computer, actual_space.as_deref())?;
                return Err(Error::Conflict(
                    "a Worker Pod still occupies this Worker's Workspace".to_owned(),
                ));
            }
            if !self.all_pods_using_pvc(computer).await?.is_empty() {
                return Err(Error::Conflict(
                    "another Pod occupies this Worker's Workspace".to_owned(),
                ));
            }
            if !self.worker_job_candidates(computer).await?.is_empty() {
                return Err(Error::Conflict(
                    "a Job still occupies this Worker's Workspace".to_owned(),
                ));
            }
            let pvc = self
                .resolve_pvc_intents_with(
                    computer,
                    actual_space.as_deref(),
                    &pvc,
                    None,
                    None,
                    Some(TransferKind::Restore),
                )
                .await?;
            Some((pvc, actual_space))
        } else {
            None
        };
        let (pvc, actual_space) = match repaired_pvc {
            Some(existing) => existing,
            None => {
                if let Some(pod) = self
                    .pods
                    .get_opt(&pod_name(computer))
                    .await
                    .map_err(backend_error)?
                {
                    validate_pod_owner(&pod, computer, space_id)?;
                    return Err(Error::Conflict(
                        "a Worker Pod still occupies this Worker's Workspace".to_owned(),
                    ));
                }
                if !self.all_pods_using_pvc(computer).await?.is_empty() {
                    return Err(Error::Conflict(
                        "another Pod occupies this Worker's Workspace".to_owned(),
                    ));
                }
                if !self.worker_job_candidates(computer).await?.is_empty() {
                    return Err(Error::Conflict(
                        "a Job still occupies this Worker's Workspace".to_owned(),
                    ));
                }
                let pvc = self
                    .create_restore_pvc(
                        computer,
                        space_id,
                        epoch,
                        &image,
                        request.public_host.as_deref(),
                        generation,
                    )
                    .await?;
                let actual_space = pvc_space(&pvc);
                (pvc, actual_space)
            }
        };
        let headers = transfer::encode_transfer_headers(&request.download_headers)
            .map_err(Error::BadRequest)?;
        self.ensure_token_secret(
            computer,
            actual_space.as_deref(),
            &request.token,
            epoch,
            &pvc,
        )
        .await?;
        self.delete_stale_transfer_secrets(computer, actual_space.as_deref(), epoch, &pvc, None)
            .await?;
        self.verify_worker_epoch(computer, actual_space.as_deref(), epoch, &pvc)
            .await?;
        let pvc = self
            .set_pvc_intent(computer, &pvc, RESTORE_INTENT_ANNOTATION, Some(generation))
            .await?;
        let secret = self.transfer_secret_object(
            computer,
            actual_space.as_deref(),
            generation,
            &request.download_url,
            &headers,
        );
        self.ensure_transfer_secret(computer, actual_space.as_deref(), epoch, &pvc, &secret)
            .await?;
        let job = self.transfer_job(
            TransferKind::Restore,
            computer,
            actual_space.as_deref(),
            &image,
            generation,
            Some(&request.sha256),
        );
        self.create_transfer_job(computer, actual_space.as_deref(), epoch, &pvc, &job)
            .await?;
        self.clear_pvc_intent(computer, &pvc, RESTORE_INTENT_ANNOTATION)
            .await?;
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.restore_started",
            computer,
            space = actual_space.as_deref().unwrap_or_default(),
            generation,
            "Supervisor started a Workspace restore Job"
        );
        Ok(generation)
    }

    /// Returns the restore state for one Worker without requiring an epoch.
    pub async fn restore_status(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<RestoreStatusResponse, Error> {
        tokio::time::timeout(REQUEST_BUDGET, self.restore_status_live(computer, space_id))
            .await
            .map_err(|_| Error::RequestTimeout)?
    }

    async fn restore_status_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<RestoreStatusResponse, Error> {
        let _guard = self.lock_space(space_id).await;
        let pvc = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
            if is_not_found(&error) {
                Error::NotFound("the Worker does not exist".to_owned())
            } else {
                backend_error(error)
            }
        })?;
        validate_pvc_owner(&pvc, computer, space_id)?;
        let actual_space = pvc_space(&pvc);
        let generation = pvc_transfer_generation(&pvc, TransferKind::Restore)?;
        if generation == 0 {
            return Ok(RestoreStatusResponse {
                state: TransferState::None,
                generation: 0,
            });
        }
        let job = self
            .current_transfer_job(
                computer,
                actual_space.as_deref(),
                &pvc,
                TransferKind::Restore,
            )
            .await?;
        let pod_failed = match &job {
            Some(job) => self
                .transfer_pod(job, computer)
                .await?
                .as_ref()
                .is_some_and(transfer::restore_pod_failed),
            None => false,
        };
        let state = observed_restore_state(
            pvc_restore_state(&pvc)?,
            job.as_ref(),
            pod_failed,
            pvc_has_intent(&pvc, TransferKind::Restore),
        );
        let terminal = match &job {
            None => !pvc_has_intent(&pvc, TransferKind::Restore),
            Some(job) => job_is_failed(job) || job_is_complete(job),
        };
        if terminal
            && let Err(error) = self
                .reconcile_delete_transfer_secret(computer, actual_space.as_deref(), generation)
                .await
        {
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer_secret_cleanup_failed",
                computer,
                space = actual_space.as_deref().unwrap_or_default(),
                generation,
                %error,
                "cannot delete a terminal restore Secret"
            );
        }
        Ok(RestoreStatusResponse { state, generation })
    }

    /// Deletes one Worker, its PVC, token Secret, and reset Jobs.
    pub async fn delete_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<(), Error> {
        self.run_live(Box::pin(self.delete_worker_live(computer, space_id, epoch)))
            .await
    }

    async fn delete_worker_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<(), Error> {
        let request_started = tokio::time::Instant::now();
        self.assert_live()?;
        self.wait_cache_before_mutation().await?;
        let _guard = self.lock_space(space_id).await;
        let observed_pvc = self
            .pvcs
            .get_opt(&pvc_name(computer))
            .await
            .map_err(backend_error)?
            .map(|pvc| {
                validate_pvc_owner(&pvc, computer, space_id)?;
                ensure_epoch_not_regressed(pvc_epoch(&pvc)?, epoch)?;
                Ok::<_, Error>(pvc)
            })
            .transpose()?;

        let deterministic_pod = self
            .pods
            .get_opt(&pod_name(computer))
            .await
            .map_err(backend_error)?;
        let jobs = self.worker_job_candidates(computer).await?;
        let mut job_uids = Vec::with_capacity(jobs.len());
        for job in &jobs {
            worker_space(job.meta(), computer)?;
            validate_managed_job_identity(job.meta(), computer)?;
            job_uids.push(
                job.meta()
                    .uid
                    .clone()
                    .ok_or_else(|| Error::Internal("a reset Job has no uid".to_owned()))?,
            );
        }
        let mut secrets = Vec::new();
        if let Some(secret) = self
            .secrets
            .get_opt(&secret_name(computer))
            .await
            .map_err(backend_error)?
        {
            validate_secret_owner(&secret, computer, space_id)?;
            validate_secret_role(&secret, ManagedRole::Worker)?;
            secrets.push(secret);
        }
        for secret in self
            .secrets
            .list(&ListParams::default().labels(&computer_selector(computer)))
            .await
            .map_err(backend_error)?
            .items
        {
            if secrets
                .iter()
                .any(|existing| existing.name_any() == secret.name_any())
            {
                continue;
            }
            let name = secret.name_any();
            if name == secret_name(computer) {
                validate_secret_owner(&secret, computer, space_id)?;
                validate_secret_role(&secret, ManagedRole::Worker)?;
                secrets.push(secret);
            } else if transfer::transfer_secret_generation(&name, computer).is_some() {
                validate_secret_owner(&secret, computer, space_id)?;
                validate_secret_role(&secret, ManagedRole::Transfer)?;
                secrets.push(secret);
            }
            // An unrelated Secret that merely carries our computer label is
            // foreign and preserved.
        }
        for job in &jobs {
            if managed_role(job.meta())? != ManagedRole::Transfer {
                continue;
            }
            let Some((_, generation)) = transfer::transfer_job_parts(&job.name_any(), computer)
            else {
                continue;
            };
            let name = transfer::transfer_secret_name(computer, generation);
            if secrets.iter().any(|existing| existing.name_any() == name) {
                continue;
            }
            if let Some(secret) = self.secrets.get_opt(&name).await.map_err(backend_error)? {
                validate_secret_owner(&secret, computer, space_id)?;
                validate_secret_role(&secret, ManagedRole::Transfer)?;
                secrets.push(secret);
            }
        }
        let mut pods = Vec::new();
        if let Some(pod) = deterministic_pod {
            pods.push(pod);
        }
        for pod in self.all_pods_using_pvc(computer).await? {
            if pods
                .iter()
                .any(|existing| existing.name_any() == pod.name_any())
            {
                continue;
            }
            if pod_owned_by_any(&pod, &job_uids) {
                pods.push(pod);
            } else {
                return Err(Error::Conflict(
                    "an unowned Pod occupies this Worker's Workspace".to_owned(),
                ));
            }
        }
        if observed_pvc.is_none() && pods.is_empty() && secrets.is_empty() && jobs.is_empty() {
            if let Some(space_id) = space_id
                && self.space_is_purged(space_id).await?
            {
                return Ok(());
            }
            return Err(Error::NotFound("the Worker does not exist".to_owned()));
        }

        let mut observed_spaces = Vec::new();
        if let Some(pvc) = &observed_pvc {
            observed_spaces.push(pvc_space(pvc));
        }
        for pod in &pods {
            observed_spaces.push(worker_space(pod.meta(), computer)?);
        }
        for secret in &secrets {
            observed_spaces.push(worker_space(secret.meta(), computer)?);
        }
        for job in &jobs {
            observed_spaces.push(worker_space(job.meta(), computer)?);
        }
        let residual_space = observed_spaces
            .iter()
            .find(|space| space.is_some())
            .cloned()
            .flatten();
        if observed_spaces
            .iter()
            .any(|space| space.as_deref() != residual_space.as_deref())
        {
            return Err(Error::Conflict("Worker ownership changed".to_owned()));
        }
        let actual_space = residual_space;
        validate_optional_owner(actual_space.as_deref(), space_id)?;
        let pvc = if observed_pvc.is_some() {
            Some(self.prepare_worker(computer, space_id, epoch).await?)
        } else {
            None
        };
        if let Some(space) = &actual_space {
            self.ensure_space_epoch(space, epoch).await?;
        }
        if let Some(pvc) = &pvc {
            self.verify_worker_epoch(computer, actual_space.as_deref(), epoch, pvc)
                .await?;
        }
        let pvc = if let Some(pvc) = pvc {
            let pod = pods.iter().find(|pod| pod.name_any() == pod_name(computer));
            let generation = pvc_reset_generation(&pvc)?;
            let job = jobs
                .iter()
                .find(|job| job.name_any() == reset_job_name(computer, generation));
            Some(
                self.resolve_pvc_intents(computer, actual_space.as_deref(), &pvc, pod, job)
                    .await?,
            )
        } else {
            None
        };
        if jobs.iter().any(|job| {
            managed_role(job.meta()).ok() == Some(ManagedRole::Transfer) && job_is_active(job)
        }) {
            return Err(Error::Conflict(
                "a transfer Job is still running for this Worker".to_owned(),
            ));
        }

        for job in &jobs {
            delete_observed_retry(&self.jobs, job, self, |current: &Job| {
                let supervisor = self.clone();
                let metadata = current.meta().clone();
                let pvc = pvc.clone();
                let space = actual_space.clone();
                async move {
                    supervisor
                        .validate_worker_delete(
                            &metadata,
                            computer,
                            space.as_deref(),
                            epoch,
                            pvc.as_ref(),
                        )
                        .await
                }
            })
            .await?;
        }
        self.wait_for_jobs_gone(&jobs, request_started).await?;
        for pod in self.all_pods_using_pvc(computer).await? {
            if pods
                .iter()
                .any(|existing| existing.name_any() == pod.name_any())
            {
                continue;
            }
            if pod_owned_by_any(&pod, &job_uids) {
                worker_space(pod.meta(), computer)?;
                pods.push(pod);
            } else {
                return Err(Error::Conflict(
                    "an unowned Pod occupies this Worker's Workspace".to_owned(),
                ));
            }
        }
        for pod in &pods {
            delete_observed_retry(&self.pods, pod, self, |current: &Pod| {
                let supervisor = self.clone();
                let metadata = current.meta().clone();
                let pvc = pvc.clone();
                let space = actual_space.clone();
                async move {
                    supervisor
                        .validate_worker_delete(
                            &metadata,
                            computer,
                            space.as_deref(),
                            epoch,
                            pvc.as_ref(),
                        )
                        .await
                }
            })
            .await?;
        }
        self.wait_for_pods_gone(&pods, request_started).await?;
        for secret in &secrets {
            delete_observed_retry(&self.secrets, secret, self, |current: &Secret| {
                let supervisor = self.clone();
                let metadata = current.meta().clone();
                let pvc = pvc.clone();
                let space = actual_space.clone();
                async move {
                    supervisor
                        .validate_worker_delete(
                            &metadata,
                            computer,
                            space.as_deref(),
                            epoch,
                            pvc.as_ref(),
                        )
                        .await
                }
            })
            .await?;
        }
        if let Some(pvc) = &pvc {
            let supervisor = self.clone();
            let space = actual_space.clone();
            delete_observed_retry(
                &self.pvcs,
                pvc,
                self,
                move |current: &PersistentVolumeClaim| {
                    let current = current.clone();
                    let supervisor = supervisor.clone();
                    let space = space.clone();
                    async move {
                        validate_pvc_owner(&current, computer, space.as_deref())?;
                        ensure_same_uid(&current, pvc)?;
                        ensure_epoch_not_regressed(pvc_epoch(&current)?, epoch)?;
                        if let Some(space) = &space {
                            supervisor.ensure_space_epoch(space, epoch).await?;
                        }
                        Ok(())
                    }
                },
            )
            .await?;
        }
        Ok(())
    }

    /// Deletes every Worker in one Space, optionally retaining Workspace PVCs.
    pub async fn delete_space_workers(
        &self,
        space_id: &str,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), Error> {
        self.run_live(Box::pin(
            self.delete_space_workers_live(space_id, keep_data, epoch),
        ))
        .await
    }

    async fn delete_space_workers_live(
        &self,
        space_id: &str,
        keep_data: bool,
        mut epoch: u64,
    ) -> Result<(), Error> {
        self.assert_live()?;
        self.wait_cache_before_mutation().await?;
        let _guard = self.lock_space(Some(space_id)).await;
        if let Some(config_map) = self
            .config_maps
            .get_opt(&config_map_name(space_id))
            .await
            .map_err(backend_error)?
        {
            validate_space_config_map(&config_map, space_id)?;
            if config_map
                .data
                .as_ref()
                .and_then(|data| data.get(PURGED_DATA_KEY))
                .is_some_and(|purged| purged == "true")
            {
                if keep_data {
                    return Err(Error::Conflict("the Space was purged".to_owned()));
                }
                epoch = epoch.max(config_map_epoch(&config_map)?);
            }
        }
        let original_pvcs = self
            .pvcs
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items;
        for pvc in &original_pvcs {
            let computer = computer_from_name(pvc.name_any().as_str())?;
            validate_pvc_owner(pvc, &computer, Some(space_id))?;
            ensure_epoch_not_regressed(pvc_epoch(pvc)?, epoch)?;
        }
        let mut pods = self.space_pods(space_id).await?;
        let mut secrets = self.space_secrets(space_id).await?;
        let mut jobs = self.space_jobs(space_id).await?;
        for pvc in &original_pvcs {
            let computer = computer_from_name(pvc.name_any().as_str())?;
            if let Some(secret) = self
                .secrets
                .get_opt(&secret_name(&computer))
                .await
                .map_err(backend_error)?
            {
                let name = secret.name_any();
                if !secrets.iter().any(|existing| existing.name_any() == name) {
                    secrets.push(secret);
                }
            }
            if let Some(pod) = self
                .pods
                .get_opt(&pod_name(&computer))
                .await
                .map_err(backend_error)?
            {
                let name = pod.name_any();
                if !pods.iter().any(|existing| existing.name_any() == name) {
                    pods.push(pod);
                }
            }
        }
        let claims: Vec<String> = original_pvcs.iter().map(|pvc| pvc.name_any()).collect();
        for pod in self
            .resolve_cached_pods(Vec::new(), self.cache.pods_using_any_claim(&claims))
            .await?
        {
            if !pods
                .iter()
                .any(|existing| existing.name_any() == pod.name_any())
            {
                pods.push(pod);
            }
        }
        for job in self
            .resolve_cached_jobs(Vec::new(), self.cache.jobs_using_any_claim(&claims))
            .await?
        {
            if !jobs
                .iter()
                .any(|existing| existing.name_any() == job.name_any())
            {
                jobs.push(job);
            }
        }
        for pod in &pods {
            let computer = worker_computer(pod.meta())?;
            validate_worker_metadata(pod.meta(), &computer, Some(space_id))?;
        }
        for secret in &secrets {
            let computer = worker_computer(secret.meta())?;
            validate_worker_metadata(secret.meta(), &computer, Some(space_id))?;
        }
        for job in &jobs {
            let computer = worker_computer(job.meta())?;
            validate_worker_metadata(job.meta(), &computer, Some(space_id))?;
        }
        self.ensure_space_epoch(space_id, epoch).await?;
        let mut durable_pvcs = original_pvcs;
        for pvc in &mut durable_pvcs {
            let computer = computer_from_name(pvc.name_any().as_str())?;
            let pod = pods
                .iter()
                .find(|pod| pod.name_any() == pod_name(&computer));
            let generation = pvc_reset_generation(pvc)?;
            let job = jobs
                .iter()
                .find(|job| job.name_any() == reset_job_name(&computer, generation));
            *pvc = self
                .resolve_pvc_intents(&computer, Some(space_id), pvc, pod, job)
                .await?;
            if keep_data {
                *pvc = self
                    .persist_reset_before_freeze(&computer, Some(space_id), pvc)
                    .await?;
            }
        }
        if !keep_data {
            self.mark_space_purged(space_id, epoch).await?;
        }
        let mut pvcs = Vec::with_capacity(durable_pvcs.len());
        for pvc in &durable_pvcs {
            let computer = computer_from_name(pvc.name_any().as_str())?;
            pvcs.push(self.ensure_pvc_epoch(&computer, epoch, pvc).await?);
        }

        for job in &jobs {
            delete_observed_retry(&self.jobs, job, self, |current: &Job| {
                let supervisor = self.clone();
                let metadata = current.meta().clone();
                async move {
                    supervisor
                        .validate_space_delete(&metadata, space_id, epoch)
                        .await
                }
            })
            .await?;
        }
        for pod in &pods {
            delete_observed_retry(&self.pods, pod, self, |current: &Pod| {
                let supervisor = self.clone();
                let metadata = current.meta().clone();
                async move {
                    supervisor
                        .validate_space_delete(&metadata, space_id, epoch)
                        .await
                }
            })
            .await?;
        }
        for secret in &secrets {
            delete_observed_retry(&self.secrets, secret, self, |current: &Secret| {
                let supervisor = self.clone();
                let metadata = current.meta().clone();
                async move {
                    supervisor
                        .validate_space_delete(&metadata, space_id, epoch)
                        .await
                }
            })
            .await?;
        }
        if !keep_data {
            for pvc in &pvcs {
                let computer = computer_from_name(pvc.name_any().as_str())?;
                let supervisor = self.clone();
                delete_observed_retry(
                    &self.pvcs,
                    pvc,
                    self,
                    move |current: &PersistentVolumeClaim| {
                        let current = current.clone();
                        let supervisor = supervisor.clone();
                        let computer = computer.clone();
                        async move {
                            validate_pvc_owner(&current, &computer, Some(space_id))?;
                            ensure_same_uid(&current, pvc)?;
                            ensure_epoch_not_regressed(pvc_epoch(&current)?, epoch)?;
                            supervisor.ensure_space_epoch(space_id, epoch).await?;
                            Ok(())
                        }
                    },
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Reconciles N-1 leftovers that predate the intent and purge labels.
    ///
    /// The Leader runs this once when it starts (and after every takeover).
    /// It locates unlabeled intent PVCs and uncleaned tombstones, fixes their
    /// labels, and cleans the leftover resources. Every later
    /// [`Self::reconcile_namespace`] pass queries only the two label selectors
    /// and makes no per-object request for healthy PVCs or cleaned tombstones.
    pub async fn reconcile_legacy_once(&self) -> Result<(), Error> {
        self.run_live(Box::pin(self.reconcile_legacy_once_live()))
            .await
    }

    async fn reconcile_legacy_once_live(&self) -> Result<(), Error> {
        self.assert_live()?;
        let mut failures = Vec::new();
        let pvcs = self
            .pvcs
            .list(&ListParams::default().labels(&format!("{WORKER_LABEL}=1")))
            .await
            .map_err(backend_error)?
            .items;
        for pvc in pvcs {
            self.assert_live()?;
            let space_id = pvc_space(&pvc);
            let _guard = self.lock_space(space_id.as_deref()).await;
            if let Err(error) = self.reconcile_pvc_intents(&pvc).await {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                tracing::warn!(
                    %error,
                    space = %space_id.unwrap_or_default(),
                    resource = %pvc.name_any(),
                    "cannot reconcile a legacy Worker intent"
                );
                failures.push(format!("PersistentVolumeClaim/{}: {error}", pvc.name_any()));
            }
        }

        let config_maps = self
            .config_maps
            .list(&ListParams::default().labels(SPACE_LABEL))
            .await
            .map_err(backend_error)?
            .items;
        for config_map in config_maps {
            self.assert_live()?;
            let Some(space_id) = resource_space(config_map.meta()) else {
                continue;
            };
            let purged = config_map
                .data
                .as_ref()
                .and_then(|data| data.get(PURGED_DATA_KEY))
                .is_some_and(|value| value == "true");
            let cleaned = config_map
                .data
                .as_ref()
                .and_then(|data| data.get(PURGED_CLEANED_DATA_KEY))
                .is_some_and(|value| value == "true");
            if !purged || cleaned {
                continue;
            }
            let _guard = self.lock_space(Some(&space_id)).await;
            if let Err(error) = self.reconcile_purged_space(&config_map, &space_id).await {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                tracing::warn!(
                    %error,
                    space = %space_id,
                    resource = %config_map.name_any(),
                    "cannot reconcile a legacy Space tombstone"
                );
                failures.push(format!("ConfigMap/{}: {error}", config_map.name_any()));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            let summary = failures
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ");
            Err(Error::Kubernetes(format!(
                "legacy reconciliation left {} resource(s) unresolved: {summary}",
                failures.len()
            )))
        }
    }

    /// Reconciles the labeled intent PVCs and pending purge tombstones.
    pub async fn reconcile_namespace(&self) -> Result<(), Error> {
        self.run_live(Box::pin(self.reconcile_namespace_live()))
            .await
    }

    async fn reconcile_namespace_live(&self) -> Result<(), Error> {
        self.assert_live()?;
        let config_maps = self
            .config_maps
            .list(&ListParams::default().labels(&purge_pending_selector()))
            .await
            .map_err(backend_error)?
            .items;
        for tombstone in config_maps {
            self.assert_live()?;
            let Some(space_id) = resource_space(tombstone.meta()) else {
                continue;
            };
            let _guard = self.lock_space(Some(&space_id)).await;
            if let Err(error) = self.reconcile_purged_space(&tombstone, &space_id).await {
                tracing::warn!(
                    %error,
                    space = %space_id,
                    resource = %tombstone.name_any(),
                    "cannot reconcile a purged Space"
                );
            }
        }

        let pvcs = self
            .pvcs
            .list(&ListParams::default().labels(&intent_selector()))
            .await
            .map_err(backend_error)?
            .items;
        for pvc in pvcs {
            self.assert_live()?;
            let space_id = pvc_space(&pvc);
            let _guard = self.lock_space(space_id.as_deref()).await;
            if let Err(error) = self.reconcile_pvc_intents(&pvc).await {
                tracing::warn!(
                    %error,
                    space = %space_id.unwrap_or_default(),
                    resource = %pvc.name_any(),
                    "cannot reconcile a Worker intent"
                );
            }
        }
        if let Err(error) = self.reconcile_transfer_resources().await {
            if matches!(error, Error::NotLeader) {
                return Err(error);
            }
            tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.transfer_reconcile_failed",
                %error,
                "cannot reconcile transfer resources"
            );
        }
        Ok(())
    }

    /// Clears expired intents on one Worker PVC and keeps its intent label in
    /// step with the annotations that remain.
    async fn reconcile_pvc_intents(&self, pvc: &PersistentVolumeClaim) -> Result<(), Error> {
        let computer = match reconciled_intent_pvc_computer(pvc.meta()) {
            Ok(computer) => computer,
            Err(error) => {
                tracing::warn!(
                    %error,
                    kind = "PersistentVolumeClaim",
                    name = %pvc.name_any(),
                    worker = label_value(pvc.meta(), WORKER_LABEL),
                    computer = label_value(pvc.meta(), COMPUTER_LABEL),
                    space = label_value(pvc.meta(), SPACE_LABEL),
                    "preserving a foreign PVC during intent reconciliation"
                );
                return Ok(());
            }
        };
        let mut current = pvc.clone();
        for annotation in INTENT_ANNOTATIONS {
            let expired = current
                .metadata
                .annotations
                .as_ref()
                .and_then(|annotations| annotations.get(annotation))
                .and_then(|value| parse_intent(annotation, value).ok())
                // Match request resolution: truncated Unix seconds make
                // equality conservative, so only age > window expires.
                .is_some_and(|timestamp| {
                    u64::try_from((self.unix_clock)().saturating_sub(timestamp.0))
                        .is_ok_and(|age| age > self.config.intent_window_seconds())
                });
            if expired {
                current = self
                    .clear_pvc_intent(&computer, &current, annotation)
                    .await?;
            }
        }
        let has_intent = has_pvc_intent(&current);
        let labeled = current
            .metadata
            .labels
            .as_ref()
            .and_then(|labels| labels.get(INTENT_LABEL))
            .is_some_and(|value| value == "1");
        if has_intent != labeled {
            self.patch_pvc_intent(&computer, &current, None, None)
                .await?;
        }
        Ok(())
    }

    /// Deletes what one pending tombstone still has and marks it cleaned once
    /// no Job, Pod, Secret, or PVC of the Space remains.
    async fn reconcile_purged_space(
        &self,
        tombstone: &ConfigMap,
        space_id: &str,
    ) -> Result<(), Error> {
        let identity_valid = tombstone.name_any() == config_map_name(space_id)
            && validate_space_config_map(tombstone, space_id).is_ok();
        let purged = tombstone
            .data
            .as_ref()
            .and_then(|data| data.get(PURGED_DATA_KEY))
            .map(String::as_str);
        if !identity_valid || purged != Some("true") {
            tracing::warn!(
                kind = "ConfigMap",
                name = %tombstone.name_any(),
                worker = label_value(tombstone.meta(), WORKER_LABEL),
                computer = label_value(tombstone.meta(), COMPUTER_LABEL),
                space = label_value(tombstone.meta(), SPACE_LABEL),
                "ignoring an invalid Space tombstone"
            );
            return Ok(());
        }
        let purged_at = tombstone
            .data
            .as_ref()
            .and_then(|data| data.get(PURGED_AT_DATA_KEY))
            .and_then(|value| value.parse::<i64>().ok());

        let selector = space_selector(space_id);
        let jobs = self
            .jobs
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?
            .items;
        let pods = self
            .pods
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?
            .items;
        let secrets = self
            .secrets
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?
            .items;
        let pvcs = self
            .pvcs
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?
            .items;
        let mut delete_failures = 0_usize;

        for job in jobs {
            let computer = match reconciled_job_computer(job.meta(), space_id) {
                Ok(computer) => computer,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        kind = "Job",
                        name = %job.name_any(),
                        worker = label_value(job.meta(), WORKER_LABEL),
                        computer = label_value(job.meta(), COMPUTER_LABEL),
                        space = label_value(job.meta(), SPACE_LABEL),
                        "preserving a foreign Job during reconciliation"
                    );
                    continue;
                }
            };
            let validate_space = space_id.to_owned();
            if let Err(error) =
                delete_observed_retry(&self.jobs, &job, self, move |current: &Job| {
                    let current = current.clone();
                    let computer = computer.clone();
                    let space = validate_space.clone();
                    async move { validate_reconciled_job(&current, &space, &computer) }
                })
                .await
            {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                if !matches!(error, Error::Conflict(_)) {
                    delete_failures += 1;
                }
                tracing::warn!(%error, space = %space_id, resource = %job.name_any(), "cannot remove a purged Job");
            }
        }
        for pod in pods {
            let computer = match reconciled_pod_computer(pod.meta(), space_id) {
                Ok(computer) => computer,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        kind = "Pod",
                        name = %pod.name_any(),
                        worker = label_value(pod.meta(), WORKER_LABEL),
                        computer = label_value(pod.meta(), COMPUTER_LABEL),
                        space = label_value(pod.meta(), SPACE_LABEL),
                        "preserving a foreign Pod during reconciliation"
                    );
                    continue;
                }
            };
            let validate_space = space_id.to_owned();
            if let Err(error) =
                delete_observed_retry(&self.pods, &pod, self, move |current: &Pod| {
                    let current = current.clone();
                    let computer = computer.clone();
                    let space = validate_space.clone();
                    async move { validate_reconciled_pod(&current, &space, &computer) }
                })
                .await
            {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                if !matches!(error, Error::Conflict(_)) {
                    delete_failures += 1;
                }
                tracing::warn!(%error, space = %space_id, resource = %pod.name_any(), "cannot remove a purged Pod");
            }
        }
        for secret in secrets {
            let computer = match reconciled_secret_computer(secret.meta(), space_id) {
                Ok(computer) => computer,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        kind = "Secret",
                        name = %secret.name_any(),
                        worker = label_value(secret.meta(), WORKER_LABEL),
                        computer = label_value(secret.meta(), COMPUTER_LABEL),
                        space = label_value(secret.meta(), SPACE_LABEL),
                        "preserving a foreign Secret during reconciliation"
                    );
                    continue;
                }
            };
            let validate_space = space_id.to_owned();
            if let Err(error) =
                delete_observed_retry(&self.secrets, &secret, self, move |current: &Secret| {
                    let current = current.clone();
                    let computer = computer.clone();
                    let space = validate_space.clone();
                    async move { validate_reconciled_secret(&current, &space, &computer) }
                })
                .await
            {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                if !matches!(error, Error::Conflict(_)) {
                    delete_failures += 1;
                }
                tracing::warn!(%error, space = %space_id, resource = %secret.name_any(), "cannot remove a purged Secret");
            }
        }
        for pvc in pvcs {
            let computer = match reconciled_pvc_computer(pvc.meta(), space_id) {
                Ok(computer) => computer,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        kind = "PersistentVolumeClaim",
                        name = %pvc.name_any(),
                        worker = label_value(pvc.meta(), WORKER_LABEL),
                        computer = label_value(pvc.meta(), COMPUTER_LABEL),
                        space = label_value(pvc.meta(), SPACE_LABEL),
                        "preserving a foreign PVC during reconciliation"
                    );
                    continue;
                }
            };
            let validate_space = space_id.to_owned();
            if let Err(error) = delete_observed_retry(
                &self.pvcs,
                &pvc,
                self,
                move |current: &PersistentVolumeClaim| {
                    let current = current.clone();
                    let computer = computer.clone();
                    let space = validate_space.clone();
                    async move { validate_reconciled_pvc(&current, &space, &computer) }
                },
            )
            .await
            {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                if !matches!(error, Error::Conflict(_)) {
                    delete_failures += 1;
                }
                tracing::warn!(%error, space = %space_id, resource = %pvc.name_any(), "cannot remove a purged PVC");
            }
        }
        if delete_failures > 0 {
            return Err(Error::Kubernetes(format!(
                "purging Space {space_id} left {delete_failures} resource(s) that could not be deleted"
            )));
        }

        // Always confirm emptiness with four fresh label queries. The initial
        // lists may predate deletes or a late create that landed while this
        // pass was running; only the post-delete confirmation may unlock the
        // cleaned marker.
        let remaining = !(self.space_jobs(space_id).await?.is_empty()
            && self.space_pods(space_id).await?.is_empty()
            && self.space_secrets(space_id).await?.is_empty()
            && self.space_pvcs(space_id).await?.is_empty());
        if remaining {
            return self.ensure_space_cleanup_pending(space_id).await;
        }
        let Some(purged_at) = purged_at else {
            // An N-1 tombstone without a timestamp starts its safety window now.
            return self.ensure_space_cleanup_pending(space_id).await;
        };
        let age = (self.unix_clock)().saturating_sub(purged_at);
        if age < i64::try_from(PURGE_QUIESCENCE_SECONDS).unwrap_or(i64::MAX) {
            return self.ensure_space_cleanup_pending(space_id).await;
        }
        self.mark_space_cleaned(space_id, purged_at).await
    }

    /// Removes orphaned or stale transfer Jobs, child Pods, and credential
    /// Secrets, and drops the transfer index label from idle PVCs.
    ///
    /// A periodic pass runs a fixed number of selector-scoped LISTs and never
    /// reads one object per transfer resource: transfer Jobs and Secrets
    /// (`neha.worker=1,neha.role=transfer`), transfer-indexed PVCs
    /// (`neha.worker=1,neha.transfer=1`, not the namespace's entire Worker PVC
    /// set), and, only when a transfer Job exists, transfer Pods.
    ///
    /// A transfer Job keeps its Job and Pod after finishing so `GET /archive`
    /// and `GET /restore` can still report the terminal result, but its
    /// credential Secret is deleted as soon as the Job is terminal. A Job
    /// whose PVC disappeared, or whose generation the PVC no longer records,
    /// is removed with its child Pods. A Secret whose Job is missing survives
    /// while the PVC records its generation and a transfer intent may still
    /// create that Job, and while the Secret is younger than
    /// [`TRANSFER_SECRET_CREATION_GRACE_SECONDS`]. Older orphan Secrets are
    /// deleted only after one fresh Jobs label LIST confirms that no Job
    /// appeared after the pass's first Jobs snapshot. Deletes carry the listed
    /// `uid` and `resourceVersion` as preconditions; a concurrent change fails
    /// closed and is retried on the next pass.
    async fn reconcile_transfer_resources(&self) -> Result<(), Error> {
        let selector = transfer_selector();
        let jobs = self
            .jobs
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?
            .items;
        let secrets = self
            .secrets
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?
            .items;
        let pvcs = self
            .pvcs
            .list(&ListParams::default().labels(&transfer_pvc_selector()))
            .await
            .map_err(backend_error)?
            .items;
        if jobs.is_empty() && secrets.is_empty() && pvcs.is_empty() {
            return Ok(());
        }
        let pods = if jobs.is_empty() {
            Vec::new()
        } else {
            self.pods
                .list(&ListParams::default().labels(&selector))
                .await
                .map_err(backend_error)?
                .items
        };
        let mut pvcs_by_computer: BTreeMap<String, PersistentVolumeClaim> = BTreeMap::new();
        for pvc in pvcs {
            let Some(name) = pvc.metadata.name.as_deref() else {
                continue;
            };
            let Ok(computer) = computer_from_name(name) else {
                continue;
            };
            pvcs_by_computer.entry(computer).or_insert(pvc);
        }
        let jobs_by_name: BTreeMap<String, Job> =
            jobs.into_iter().map(|job| (job.name_any(), job)).collect();
        let secrets_by_name: BTreeMap<String, Secret> = secrets
            .into_iter()
            .map(|secret| (secret.name_any(), secret))
            .collect();
        let mut removed_jobs: BTreeSet<String> = BTreeSet::new();
        let mut removed_secrets: BTreeSet<String> = BTreeSet::new();
        let mut kept_jobs_computers: BTreeSet<String> = BTreeSet::new();
        let mut kept_secrets_computers: BTreeSet<String> = BTreeSet::new();

        for job in jobs_by_name.values() {
            self.assert_live()?;
            let metadata = job.meta().clone();
            let (computer, space) = match canonical_worker(&metadata) {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        kind = "Job",
                        name = %job.name_any(),
                        worker = label_value(&metadata, WORKER_LABEL),
                        computer = label_value(&metadata, COMPUTER_LABEL),
                        space = label_value(&metadata, SPACE_LABEL),
                        "preserving a foreign transfer Job during reconciliation"
                    );
                    continue;
                }
            };
            let _guard = self.lock_space(space.as_deref()).await;
            let (kind, generation) =
                match transfer_job_identity(&metadata, &computer, space.as_deref()) {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            kind = "Job",
                            name = %job.name_any(),
                            worker = label_value(&metadata, WORKER_LABEL),
                            computer = label_value(&metadata, COMPUTER_LABEL),
                            space = label_value(&metadata, SPACE_LABEL),
                            "preserving a foreign transfer Job during reconciliation"
                        );
                        kept_jobs_computers.insert(computer);
                        continue;
                    }
                };
            let pvc = match pvcs_by_computer.get(&computer) {
                None => None,
                Some(pvc) => {
                    if let Err(error) = validate_pvc_owner(pvc, &computer, space.as_deref()) {
                        tracing::warn!(
                            %error,
                            kind = "Job",
                            name = %job.name_any(),
                            computer = %computer,
                            space = space.as_deref().unwrap_or("-"),
                            "preserving a transfer Job whose PVC belongs to another owner"
                        );
                        kept_jobs_computers.insert(computer);
                        continue;
                    }
                    Some(pvc)
                }
            };
            let matching =
                pvc.is_some_and(|pvc| pvc_transfer_generation(pvc, kind).ok() == Some(generation));
            let terminal = job_is_complete(job) || job_is_failed(job);
            if matching {
                kept_jobs_computers.insert(computer.clone());
            } else {
                removed_jobs.insert(job.name_any());
            }
            if (!matching || terminal)
                && let Some(secret) =
                    secrets_by_name.get(&transfer::transfer_secret_name(&computer, generation))
            {
                match transfer_secret_identity(secret.meta(), &computer, space.as_deref()) {
                    Ok(_) => {
                        removed_secrets.insert(secret.name_any());
                        if let Err(error) = self.delete_listed_object(&self.secrets, secret).await {
                            if matches!(error, Error::NotLeader) {
                                return Err(error);
                            }
                            tracing::warn!(
                                %error,
                                space = space.as_deref().unwrap_or_default(),
                                resource = %secret.name_any(),
                                "cannot remove a transfer Secret"
                            );
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            kind = "Secret",
                            name = %secret.name_any(),
                            worker = label_value(secret.meta(), WORKER_LABEL),
                            computer = label_value(secret.meta(), COMPUTER_LABEL),
                            space = label_value(secret.meta(), SPACE_LABEL),
                            "preserving a foreign transfer Secret during reconciliation"
                        );
                        kept_secrets_computers.insert(computer.clone());
                    }
                }
            }
            if !matching {
                if let Some(job_uid) = job.meta().uid.as_deref() {
                    for pod in pods.iter().filter(|pod| pod_owned_by(pod, job_uid)) {
                        if let Err(error) =
                            transfer_pod_identity(pod.meta(), &computer, space.as_deref())
                        {
                            tracing::warn!(
                                %error,
                                kind = "Pod",
                                name = %pod.name_any(),
                                "preserving a foreign transfer Pod during reconciliation"
                            );
                            continue;
                        }
                        if let Err(error) = self.delete_listed_object(&self.pods, pod).await {
                            if matches!(error, Error::NotLeader) {
                                return Err(error);
                            }
                            tracing::warn!(
                                %error,
                                space = space.as_deref().unwrap_or_default(),
                                resource = %pod.name_any(),
                                "cannot remove a transfer Pod"
                            );
                        }
                    }
                }
                if let Err(error) = self.delete_listed_object(&self.jobs, job).await {
                    if matches!(error, Error::NotLeader) {
                        return Err(error);
                    }
                    tracing::warn!(
                        %error,
                        space = space.as_deref().unwrap_or_default(),
                        resource = %job.name_any(),
                        "cannot remove an orphaned transfer Job"
                    );
                }
            }
        }

        let mut deletion_candidates: Vec<(Secret, String, Option<String>, u64)> = Vec::new();
        for secret in secrets_by_name.values() {
            if removed_secrets.contains(&secret.name_any()) {
                continue;
            }
            self.assert_live()?;
            let metadata = secret.meta().clone();
            let (computer, space) = match canonical_worker(&metadata) {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        kind = "Secret",
                        name = %secret.name_any(),
                        worker = label_value(&metadata, WORKER_LABEL),
                        computer = label_value(&metadata, COMPUTER_LABEL),
                        space = label_value(&metadata, SPACE_LABEL),
                        "preserving a foreign transfer Secret during reconciliation"
                    );
                    continue;
                }
            };
            let generation = match transfer_secret_identity(&metadata, &computer, space.as_deref())
            {
                Ok(generation) => generation,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        kind = "Secret",
                        name = %secret.name_any(),
                        worker = label_value(&metadata, WORKER_LABEL),
                        computer = label_value(&metadata, COMPUTER_LABEL),
                        space = label_value(&metadata, SPACE_LABEL),
                        "preserving a foreign transfer Secret during reconciliation"
                    );
                    kept_secrets_computers.insert(computer);
                    continue;
                }
            };
            let _guard = self.lock_space(space.as_deref()).await;
            let mut job_exists = false;
            for kind in [TransferKind::Archive, TransferKind::Restore] {
                let name = transfer::transfer_job_name(kind, &computer, generation);
                if let Some(job) = jobs_by_name.get(&name)
                    && !removed_jobs.contains(&name)
                    && transfer_job_identity(job.meta(), &computer, space.as_deref()).is_ok()
                {
                    job_exists = true;
                    break;
                }
            }
            if job_exists {
                kept_secrets_computers.insert(computer);
                continue;
            }
            let mut unresolved = false;
            if let Some(pvc) = pvcs_by_computer.get(&computer)
                && validate_pvc_owner(pvc, &computer, space.as_deref()).is_ok()
            {
                for kind in [TransferKind::Archive, TransferKind::Restore] {
                    if pvc_transfer_generation(pvc, kind).ok() == Some(generation)
                        && pvc_has_intent(pvc, kind)
                    {
                        unresolved = true;
                    }
                }
            }
            if unresolved {
                kept_secrets_computers.insert(computer);
                continue;
            }
            if transfer_secret_within_creation_grace(secret, (self.unix_clock)()) {
                kept_secrets_computers.insert(computer);
                continue;
            }
            deletion_candidates.push((secret.clone(), computer, space, generation));
        }
        if !deletion_candidates.is_empty() {
            // Lock every candidate Space before deciding. Archive and restore
            // hold their Space lock through the whole create sequence, so no
            // transfer can appear for these Spaces while the fresh Jobs LIST
            // below and the deletes run. Locks are acquired in sorted order;
            // no other code path holds two Space locks, so this cannot cycle.
            deletion_candidates.sort_by(|left, right| left.2.cmp(&right.2));
            let mut space_keys: Vec<Option<String>> = deletion_candidates
                .iter()
                .map(|candidate| candidate.2.clone())
                .collect();
            space_keys.dedup();
            let mut guards = Vec::with_capacity(space_keys.len());
            for space in &space_keys {
                guards.push(self.lock_space(space.as_deref()).await);
            }
            let refreshed_jobs = self
                .jobs
                .list(&ListParams::default().labels(&selector))
                .await
                .map_err(backend_error)?
                .items;
            let refreshed_by_name: BTreeMap<String, Job> = refreshed_jobs
                .into_iter()
                .map(|job| (job.name_any(), job))
                .collect();
            for (secret, computer, space, generation) in deletion_candidates {
                self.assert_live()?;
                let job_appeared = [TransferKind::Archive, TransferKind::Restore]
                    .into_iter()
                    .any(|kind| {
                        refreshed_by_name
                            .contains_key(&transfer::transfer_job_name(kind, &computer, generation))
                    });
                if job_appeared {
                    kept_jobs_computers.insert(computer.clone());
                    kept_secrets_computers.insert(computer);
                    continue;
                }
                if let Err(error) = self.delete_listed_object(&self.secrets, &secret).await {
                    if matches!(error, Error::NotLeader) {
                        return Err(error);
                    }
                    tracing::warn!(
                        %error,
                        space = space.as_deref().unwrap_or_default(),
                        resource = %secret.name_any(),
                        "cannot remove an orphaned transfer Secret"
                    );
                }
            }
            drop(guards);
        }

        for (computer, pvc) in pvcs_by_computer {
            if pvc_has_intent(&pvc, TransferKind::Archive)
                || pvc_has_intent(&pvc, TransferKind::Restore)
                || kept_jobs_computers.contains(&computer)
                || kept_secrets_computers.contains(&computer)
            {
                continue;
            }
            let space = pvc_space(&pvc);
            let _guard = self.lock_space(space.as_deref()).await;
            if let Err(error) = self
                .clear_transfer_label_snapshot(&computer, space.as_deref(), &pvc)
                .await
            {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.transfer_label_cleanup_failed",
                    computer = %computer,
                    space = space.as_deref().unwrap_or_default(),
                    %error,
                    "cannot remove the transfer index label from a Worker PVC"
                );
            }
        }
        Ok(())
    }

    async fn reconcile_delete_transfer_secret(
        &self,
        computer: &str,
        space_id: Option<&str>,
        generation: u64,
    ) -> Result<(), Error> {
        let name = transfer::transfer_secret_name(computer, generation);
        let Some(secret) = self.secrets.get_opt(&name).await.map_err(backend_error)? else {
            return Ok(());
        };
        let expected_computer = computer.to_owned();
        let expected_space = space_id.map(str::to_owned);
        delete_observed_retry(&self.secrets, &secret, self, move |current: &Secret| {
            let current = current.clone();
            let expected_computer = expected_computer.clone();
            let expected_space = expected_space.clone();
            async move {
                let current_generation = transfer_secret_identity(
                    current.meta(),
                    &expected_computer,
                    expected_space.as_deref(),
                )?;
                if current_generation != generation {
                    return Err(Error::Conflict("Secret ownership changed".to_owned()));
                }
                Ok(())
            }
        })
        .await
    }

    /// Deletes one object from a fresh label list without re-reading it.
    ///
    /// Identity was validated by the caller from the same list snapshot; the
    /// delete carries the listed `uid` and `resourceVersion` as preconditions,
    /// so a concurrent replacement or update fails closed and is retried by
    /// the next reconciliation pass. NotFound is treated as already gone.
    async fn delete_listed_object<K>(&self, api: &Api<K>, observed: &K) -> Result<(), Error>
    where
        K: Clone + Debug + DeserializeOwned + Serialize + Resource<DynamicType = ()> + ResourceExt,
    {
        let name = observed.name_any();
        let uid = observed.meta().uid.clone().ok_or_else(|| {
            Error::Internal("an observed Kubernetes object has no uid".to_owned())
        })?;
        let resource_version = resource_version(observed.meta())?;
        let params = DeleteParams {
            propagation_policy: Some(PropagationPolicy::Background),
            preconditions: Some(Preconditions {
                resource_version: Some(resource_version),
                uid: Some(uid),
            }),
            ..DeleteParams::default()
        };
        self.assert_live()?;
        match api.delete(&name, &params).await {
            Ok(_) => Ok(()),
            Err(error) if is_not_found(&error) => Ok(()),
            Err(error) if is_conflict(&error) => {
                tracing::debug!(
                    target: "neha::supervisor",
                    resource = %name,
                    "a reconciled object changed concurrently; retrying on the next pass"
                );
                Ok(())
            }
            Err(error) => Err(backend_error(error)),
        }
    }

    /// Keeps a tombstone selected by the periodic loop while cleanup persists.
    ///
    /// Also records the purge timestamp for N-1 tombstones that predate it, so
    /// the quiescence window starts before the next confirmation.
    async fn ensure_space_cleanup_pending(&self, space_id: &str) -> Result<(), Error> {
        let now = (self.unix_clock)();
        for _ in 0..EPOCH_ATTEMPTS {
            let Some(current) = self
                .config_maps
                .get_opt(&config_map_name(space_id))
                .await
                .map_err(backend_error)?
            else {
                return Ok(());
            };
            validate_space_config_map(&current, space_id)?;
            let pending = current
                .metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get(PURGE_PENDING_LABEL))
                .is_some_and(|value| value == "1");
            let has_timestamp = current
                .data
                .as_ref()
                .and_then(|data| data.get(PURGED_AT_DATA_KEY))
                .and_then(|value| value.parse::<i64>().ok())
                .is_some();
            if pending && has_timestamp {
                return Ok(());
            }
            let resource_version = resource_version(current.meta())?;
            let mut patch = json!({
                "apiVersion": "v1",
                "kind": "ConfigMap",
                "metadata": {
                    "name": config_map_name(space_id),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "labels": { PURGE_PENDING_LABEL: "1" },
                }
            });
            if !has_timestamp {
                patch["data"] = json!({ PURGED_AT_DATA_KEY: now.to_string() });
            }
            self.assert_live()?;
            match self
                .config_maps
                .patch(
                    &config_map_name(space_id),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    /// Removes the pending label and records that the tombstone is clean.
    ///
    /// Refuses to clean when the tombstone was re-armed with a newer purge
    /// timestamp or when the quiescence window is no longer satisfied.
    async fn mark_space_cleaned(
        &self,
        space_id: &str,
        expected_purged_at: i64,
    ) -> Result<(), Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let Some(current) = self
                .config_maps
                .get_opt(&config_map_name(space_id))
                .await
                .map_err(backend_error)?
            else {
                return Ok(());
            };
            validate_space_config_map(&current, space_id)?;
            let purged_at = current
                .data
                .as_ref()
                .and_then(|data| data.get(PURGED_AT_DATA_KEY))
                .and_then(|value| value.parse::<i64>().ok());
            if purged_at != Some(expected_purged_at) {
                return Ok(());
            }
            let age = (self.unix_clock)().saturating_sub(expected_purged_at);
            if age < i64::try_from(PURGE_QUIESCENCE_SECONDS).unwrap_or(i64::MAX) {
                return Ok(());
            }
            let cleaned = current
                .data
                .as_ref()
                .and_then(|data| data.get(PURGED_CLEANED_DATA_KEY))
                .is_some_and(|value| value == "true");
            let pending = current
                .metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get(PURGE_PENDING_LABEL))
                .is_some_and(|value| value == "1");
            if cleaned && !pending {
                return Ok(());
            }
            let resource_version = resource_version(current.meta())?;
            let patch = json!({
                "apiVersion": "v1",
                "kind": "ConfigMap",
                "metadata": {
                    "name": config_map_name(space_id),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "labels": { PURGE_PENDING_LABEL: Value::Null },
                },
                "data": { PURGED_CLEANED_DATA_KEY: "true" },
            });
            self.assert_live()?;
            match self
                .config_maps
                .patch(
                    &config_map_name(space_id),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    /// Starts the single-replica reconciliation loop.
    ///
    /// Without Leader election this loop first runs the full legacy scan and
    /// retries it on each period until it succeeds, then reconciles the labeled
    /// intents and tombstones. With Leader election enabled it returns
    /// immediately: the promotion work in [`Self::start_leader`] owns the legacy
    /// scan and reconciliation for each Leader generation.
    pub fn spawn_reconciliation(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            if self.leader_election_enabled() {
                return;
            }
            let mut ticker = tokio::time::interval(Duration::from_secs(RECONCILE_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut legacy_done = false;
            loop {
                ticker.tick().await;
                if !legacy_done {
                    match self.reconcile_legacy_once().await {
                        Ok(()) => {
                            legacy_done = true;
                            tracing::info!(
                                target: "neha::supervisor",
                                event = "supervisor.legacy_scan_completed",
                                "the single-replica Supervisor completed its legacy reconciliation scan"
                            );
                        }
                        Err(Error::NotLeader) => continue,
                        Err(error) => {
                            tracing::warn!(
                                target: "neha::supervisor",
                                event = "supervisor.legacy_scan_failed",
                                %error,
                                "the legacy reconciliation scan failed; retrying on the next cycle"
                            );
                        }
                    }
                }
                if let Err(error) = self.reconcile_namespace().await {
                    if matches!(error, Error::NotLeader) {
                        continue;
                    }
                    tracing::warn!(%error, "Supervisor namespace reconciliation failed");
                }
            }
        })
    }

    async fn lock_space(&self, space_id: Option<&str>) -> OwnedMutexGuard<()> {
        self.locks.lock(space_id.unwrap_or_default()).await
    }

    async fn ensure_worker_pvc(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
        epoch: u64,
    ) -> Result<PersistentVolumeClaim, Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get_opt(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            if let Some(pvc) = &current {
                validate_pvc_owner(pvc, computer, space_id)?;
                ensure_epoch_not_regressed(pvc_epoch(pvc)?, epoch)?;
            }
            if let Some(space_id) = space_id {
                self.ensure_space_epoch(space_id, epoch).await?;
            }
            if let Some(pvc) = current {
                let resource_version = resource_version(pvc.meta())?;
                let mut annotations = json!({
                    EPOCH_ANNOTATION: epoch.to_string(),
                    IMAGE_ANNOTATION: image,
                });
                if let Some(public_host) = public_host {
                    annotations[PUBLIC_HOST_ANNOTATION] = json!(public_host);
                } else {
                    annotations[PUBLIC_HOST_ANNOTATION] = Value::Null;
                }
                let patch = json!({
                    "apiVersion": "v1",
                    "kind": "PersistentVolumeClaim",
                    "metadata": {
                        "name": pvc_name(computer),
                        "namespace": self.config.namespace(),
                        "resourceVersion": resource_version,
                        "annotations": annotations,
                    }
                });
                self.assert_live()?;
                match self
                    .pvcs
                    .patch(
                        &pvc_name(computer),
                        &PatchParams::default(),
                        &Patch::Merge(&patch),
                    )
                    .await
                {
                    Ok(pvc) => return Ok(pvc),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let desired = self.pvc_object(computer, space_id, image, public_host, epoch);
                self.assert_live()?;
                match self.pvcs.create(&PostParams::default(), &desired).await {
                    Ok(pvc) => return Ok(pvc),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn prepare_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<PersistentVolumeClaim, Error> {
        let original = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
            if is_not_found(&error) {
                Error::NotFound("the Worker does not exist".to_owned())
            } else {
                backend_error(error)
            }
        })?;
        validate_pvc_owner(&original, computer, space_id)?;
        ensure_epoch_not_regressed(pvc_epoch(&original)?, epoch)?;
        let actual_space = pvc_space(&original);
        if let Some(space_id) = &actual_space {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        let pvc = self.ensure_pvc_epoch(computer, epoch, &original).await?;
        if let Some(space_id) = &actual_space {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        Ok(pvc)
    }

    async fn verify_worker_epoch(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        expected_pvc: &PersistentVolumeClaim,
    ) -> Result<(), Error> {
        let current = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
            if is_not_found(&error) {
                Error::Conflict("the Worker PVC disappeared".to_owned())
            } else {
                backend_error(error)
            }
        })?;
        validate_pvc_owner(&current, computer, space_id)?;
        ensure_same_uid(&current, expected_pvc)?;
        ensure_epoch_not_regressed(pvc_epoch(&current)?, epoch)?;
        if let Some(space_id) = space_id {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        Ok(())
    }

    async fn validate_worker_delete(
        &self,
        metadata: &ObjectMeta,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: Option<&PersistentVolumeClaim>,
    ) -> Result<(), Error> {
        validate_worker_metadata(metadata, computer, space_id)?;
        if let Some(pvc) = pvc {
            self.verify_worker_epoch(computer, space_id, epoch, pvc)
                .await?;
        } else if let Some(space_id) = space_id {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        Ok(())
    }

    async fn validate_space_delete(
        &self,
        metadata: &ObjectMeta,
        space_id: &str,
        epoch: u64,
    ) -> Result<(), Error> {
        let computer = worker_computer(metadata)?;
        validate_worker_metadata(metadata, &computer, Some(space_id))?;
        self.ensure_space_epoch(space_id, epoch).await?;
        Ok(())
    }

    async fn ensure_space_not_purged(&self, space_id: &str) -> Result<(), Error> {
        if self.space_is_purged(space_id).await? {
            return Err(Error::Conflict("the Space was purged".to_owned()));
        }
        Ok(())
    }

    /// Rejects a stale epoch only when the Space's epoch ConfigMap exists.
    ///
    /// A Space that never provisioned a Worker has no epoch ConfigMap, and the
    /// lifecycle checks every stop and reset against it. This must stay
    /// read-only: creating the ConfigMap here would leave a zombie tombstone
    /// behind every passivation that later blocks reusing the Space id.
    async fn check_space_epoch_if_present(&self, space_id: &str, epoch: u64) -> Result<(), Error> {
        let Some(config_map) = self
            .config_maps
            .get_opt(&config_map_name(space_id))
            .await
            .map_err(backend_error)?
        else {
            return Ok(());
        };
        validate_space_config_map(&config_map, space_id)?;
        ensure_epoch_not_regressed(config_map_epoch(&config_map)?, epoch)
    }

    async fn space_is_purged(&self, space_id: &str) -> Result<bool, Error> {
        let Some(config_map) = self
            .config_maps
            .get_opt(&config_map_name(space_id))
            .await
            .map_err(backend_error)?
        else {
            return Ok(false);
        };
        validate_space_config_map(&config_map, space_id)?;
        Ok(config_map
            .data
            .as_ref()
            .and_then(|data| data.get(PURGED_DATA_KEY))
            .is_some_and(|purged| purged == "true"))
    }

    async fn reject_purged_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        if let Some(pvc) = self
            .pvcs
            .get_opt(&pvc_name(computer))
            .await
            .map_err(backend_error)?
        {
            validate_pvc_owner(&pvc, computer, space_id)?;
            if let Some(space_id) = pvc_space(&pvc) {
                self.ensure_space_not_purged(&space_id).await?;
            }
        } else if let Some(space_id) = space_id {
            self.ensure_space_not_purged(space_id).await?;
        }
        Ok(())
    }

    async fn current_reset_job(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
    ) -> Result<Option<Job>, Error> {
        let generation = pvc_reset_generation(pvc)?;
        let Some(job) = self
            .jobs
            .get_opt(&reset_job_name(computer, generation))
            .await
            .map_err(backend_error)?
        else {
            return Ok(None);
        };
        validate_worker_metadata(job.meta(), computer, space_id)?;
        if managed_role(job.meta())? != ManagedRole::Worker {
            return Err(Error::Conflict(
                "the reset Job identity does not match its generation".to_owned(),
            ));
        }
        if !job_uses_pvc(&job, &pvc_name(computer))
            || !job.meta().labels.as_ref().is_some_and(|labels| {
                labels.get(RESET_GENERATION_LABEL).map(String::as_str)
                    == Some(generation.to_string().as_str())
            })
        {
            return Err(Error::Conflict(
                "the reset Job identity does not match its generation".to_owned(),
            ));
        }
        Ok(Some(job))
    }

    async fn reconcile_reset_state(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
    ) -> Result<(ResetState, PersistentVolumeClaim, bool), Error> {
        let recorded = pvc_reset_state(pvc)?;
        let job = self.current_reset_job(computer, space_id, pvc).await?;
        let active = job.as_ref().is_some_and(job_is_active);
        let complete = job.as_ref().is_some_and(job_is_complete);
        let failed = job.as_ref().is_some_and(job_is_failed);
        let interrupted = recorded == Some(ResetState::Running) && !active && !complete && !failed;
        let observed = if active {
            ResetState::Running
        } else if complete {
            ResetState::Complete
        } else if failed {
            ResetState::Failed
        } else {
            match recorded {
                Some(ResetState::Running) => ResetState::Failed,
                Some(state) => state,
                None => ResetState::None,
            }
        };
        let pvc = if observed != recorded.unwrap_or(ResetState::None) {
            self.update_pvc_reset_state(computer, pvc, observed, None)
                .await?
        } else {
            pvc.clone()
        };
        Ok((observed, pvc, interrupted))
    }

    /// Observes one Worker's restore state and persists a changed value.
    ///
    /// Only live write paths call this, so the read-only restore status
    /// endpoint never patches the PVC. A Worker with no recorded restore
    /// generation is complete. The caller receives the reconciled state
    /// together with the latest PVC.
    async fn reconcile_restore_state(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
    ) -> Result<(TransferState, PersistentVolumeClaim), Error> {
        if pvc_transfer_generation(pvc, TransferKind::Restore)? == 0 {
            return Ok((TransferState::Complete, pvc.clone()));
        }
        let recorded = pvc_restore_state(pvc)?;
        let job = self
            .current_transfer_job(computer, space_id, pvc, TransferKind::Restore)
            .await?;
        let pod_failed = match &job {
            Some(job) => self
                .transfer_pod(job, computer)
                .await?
                .as_ref()
                .is_some_and(transfer::restore_pod_failed),
            None => false,
        };
        let observed = observed_restore_state(
            recorded,
            job.as_ref(),
            pod_failed,
            pvc_has_intent(pvc, TransferKind::Restore),
        );
        let pvc = if recorded == Some(observed) {
            pvc.clone()
        } else {
            self.update_pvc_restore_state(computer, pvc, observed)
                .await?
        };
        Ok((observed, pvc))
    }

    async fn persist_reset_before_freeze(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
    ) -> Result<PersistentVolumeClaim, Error> {
        let recorded = pvc_reset_state(pvc)?;
        let job = self.current_reset_job(computer, space_id, pvc).await?;
        let state = match job {
            Some(job) if job_is_complete(&job) => ResetState::Complete,
            Some(job) if job_is_failed(&job) => ResetState::Failed,
            Some(_) => ResetState::Failed,
            None => match recorded {
                Some(ResetState::Running) => ResetState::Failed,
                Some(state) => state,
                None => ResetState::None,
            },
        };
        if state == recorded.unwrap_or(ResetState::None) {
            Ok(pvc.clone())
        } else {
            self.update_pvc_reset_state(computer, pvc, state, None)
                .await
        }
    }

    async fn begin_reset(
        &self,
        computer: &str,
        pvc: &PersistentVolumeClaim,
    ) -> Result<PersistentVolumeClaim, Error> {
        let generation = pvc_reset_generation(pvc)?
            .checked_add(1)
            .ok_or_else(|| Error::Internal("the reset generation overflowed".to_owned()))?;
        self.update_pvc_reset_state(computer, pvc, ResetState::Running, Some(generation))
            .await
    }

    async fn create_reset_job(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
        job: &Job,
    ) -> Result<(), Error> {
        let generation = pvc_reset_generation(pvc)?;
        self.assert_live()?;
        match self.jobs.create(&PostParams::default(), job).await {
            Ok(_) => Ok(()),
            Err(error) if is_conflict(&error) => {
                let existing = self
                    .jobs
                    .get(&job.name_any())
                    .await
                    .map_err(backend_error)?;
                validate_worker_metadata(existing.meta(), computer, space_id)?;
                if job_uses_pvc(&existing, &pvc_name(computer))
                    && existing.meta().labels.as_ref().is_some_and(|labels| {
                        labels.get(RESET_GENERATION_LABEL).map(String::as_str)
                            == Some(generation.to_string().as_str())
                    })
                {
                    Ok(())
                } else {
                    Err(Error::Conflict(
                        "the reset Job identity does not match its generation".to_owned(),
                    ))
                }
            }
            Err(error) => Err(backend_error(error)),
        }
    }

    /// Reads the transfer Job recorded by the PVC generation annotation.
    async fn current_transfer_job(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
        kind: TransferKind,
    ) -> Result<Option<Job>, Error> {
        let generation = pvc_transfer_generation(pvc, kind)?;
        if generation == 0 {
            return Ok(None);
        }
        let name = transfer::transfer_job_name(kind, computer, generation);
        let Some(job) = self.jobs.get_opt(&name).await.map_err(backend_error)? else {
            return Ok(None);
        };
        validate_worker_metadata(job.meta(), computer, space_id)?;
        let expected = generation.to_string();
        if managed_role(job.meta())? != ManagedRole::Transfer
            || !job_uses_pvc(&job, &pvc_name(computer))
            || job
                .meta()
                .labels
                .as_ref()
                .and_then(|labels| labels.get(kind.generation_label()))
                .map(String::as_str)
                != Some(expected.as_str())
        {
            return Err(Error::Conflict(
                "the transfer Job identity does not match its generation".to_owned(),
            ));
        }
        Ok(Some(job))
    }

    /// Writes one transfer generation annotation with a generation CAS.
    async fn update_pvc_transfer_generation(
        &self,
        computer: &str,
        expected: &PersistentVolumeClaim,
        kind: TransferKind,
        generation: u64,
    ) -> Result<PersistentVolumeClaim, Error> {
        let expected_space = pvc_space(expected);
        let expected_generation = pvc_transfer_generation(expected, kind)?;
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            validate_pvc_owner(&current, computer, expected_space.as_deref())?;
            ensure_same_uid(&current, expected)?;
            ensure_pvc_generations_unchanged(&current, expected)?;
            let recorded = pvc_transfer_generation(&current, kind)?;
            if recorded == generation {
                return Ok(current);
            }
            if recorded != expected_generation {
                return Err(Error::Conflict(
                    "the transfer generation changed during the update".to_owned(),
                ));
            }
            let resource_version = resource_version(current.meta())?;
            let patch = json!({
                "apiVersion": "v1",
                "kind": "PersistentVolumeClaim",
                "metadata": {
                    "name": pvc_name(computer),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "annotations": { kind.generation_annotation(): generation.to_string() },
                    "labels": { TRANSFER_LABEL: "1" },
                }
            });
            self.assert_live()?;
            match self
                .pvcs
                .patch(
                    &pvc_name(computer),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(pvc) => return Ok(pvc),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    /// Ensures the PVC carries the transfer index label.
    ///
    /// Returns the unchanged PVC when the label is already present; otherwise
    /// patches it with a resourceVersion CAS so concurrent intent/generation
    /// writes are not overwritten.
    async fn ensure_pvc_transfer_label(
        &self,
        computer: &str,
        expected: &PersistentVolumeClaim,
    ) -> Result<PersistentVolumeClaim, Error> {
        if pvc_has_transfer_label(expected) {
            return Ok(expected.clone());
        }
        let expected_space = pvc_space(expected);
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            validate_pvc_owner(&current, computer, expected_space.as_deref())?;
            ensure_same_uid(&current, expected)?;
            if pvc_has_transfer_label(&current) {
                return Ok(current);
            }
            let resource_version = resource_version(current.meta())?;
            let patch = json!({
                "apiVersion": "v1",
                "kind": "PersistentVolumeClaim",
                "metadata": {
                    "name": pvc_name(computer),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "labels": { TRANSFER_LABEL: "1" },
                }
            });
            self.assert_live()?;
            match self
                .pvcs
                .patch(
                    &pvc_name(computer),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(pvc) => return Ok(pvc),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    /// Removes the transfer index label once no transfer needs the PVC.
    ///
    /// Callers must hold the Computer's Space operation lock, which archive and
    /// restore hold through their whole create sequence. This check therefore
    /// re-reads the PVC and lists transfer Jobs and Secrets with computer
    /// selectors to make sure no transfer appeared between the caller's
    /// snapshot and this cleanup. A missing PVC or a concurrent change is
    /// ignored; the next reconciliation pass retries a stale label.
    async fn clear_transfer_label_when_idle(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let Some(current) = self
            .pvcs
            .get_opt(&pvc_name(computer))
            .await
            .map_err(backend_error)?
        else {
            return Ok(());
        };
        validate_pvc_owner(&current, computer, space_id)?;
        if !pvc_has_transfer_label(&current) {
            return Ok(());
        }
        if pvc_has_intent(&current, TransferKind::Archive)
            || pvc_has_intent(&current, TransferKind::Restore)
        {
            return Ok(());
        }
        let selector = format!("{},{}", transfer_selector(), computer_selector(computer));
        let jobs = self
            .jobs
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?;
        if !jobs.items.is_empty() {
            return Ok(());
        }
        let secrets = self
            .secrets
            .list(&ListParams::default().labels(&selector))
            .await
            .map_err(backend_error)?;
        if !secrets.items.is_empty() {
            return Ok(());
        }
        self.clear_transfer_label_snapshot(computer, space_id, &current)
            .await
    }

    /// Removes the transfer index label using one observed PVC version.
    ///
    /// The merge patch carries the observed `resourceVersion`, so any
    /// concurrent archive/restore PVC write fails closed with 409 and leaves
    /// the label for that newer transfer to manage. NotFound is ignored.
    async fn clear_transfer_label_snapshot(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
    ) -> Result<(), Error> {
        validate_pvc_owner(pvc, computer, space_id)?;
        if !pvc_has_transfer_label(pvc) {
            return Ok(());
        }
        let resource_version = resource_version(pvc.meta())?;
        let patch = json!({
            "apiVersion": "v1",
            "kind": "PersistentVolumeClaim",
            "metadata": {
                "name": pvc_name(computer),
                "namespace": self.config.namespace(),
                "resourceVersion": resource_version,
                "labels": { TRANSFER_LABEL: Value::Null },
            }
        });
        self.assert_live()?;
        match self
            .pvcs
            .patch(
                &pvc_name(computer),
                &PatchParams::default(),
                &Patch::Merge(&patch),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if is_not_found(&error) || is_conflict(&error) => Ok(()),
            Err(error) => Err(backend_error(error)),
        }
    }

    /// Removes transfer credential Secrets that cannot belong to a new transfer.
    ///
    /// Every stale presigned URL Secret for the Computer is deleted before a
    /// new generation writes its own, so a failed attempt never leaves usable
    /// S3 credentials behind and a new generation starts from a clean slate.
    async fn delete_stale_transfer_secrets(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        keep: Option<(TransferKind, u64)>,
    ) -> Result<(), Error> {
        let listed = self
            .secrets
            .list(&ListParams::default().labels(&computer_selector(computer)))
            .await
            .map_err(backend_error)?
            .items;
        for secret in listed {
            let name = secret.name_any();
            if name == secret_name(computer) {
                continue;
            }
            let Some(generation) = transfer::transfer_secret_generation(&name, computer) else {
                continue;
            };
            if keep.is_some_and(|(_, kept)| kept == generation) {
                continue;
            }
            validate_secret_owner(&secret, computer, space_id)?;
            if managed_role(secret.meta())? != ManagedRole::Transfer {
                continue;
            }
            let supervisor = self.clone();
            let expected_pvc = pvc.clone();
            let expected_space = space_id.map(str::to_owned);
            delete_observed_retry(&self.secrets, &secret, self, move |current: &Secret| {
                let current = current.clone();
                let supervisor = supervisor.clone();
                let expected_pvc = expected_pvc.clone();
                let expected_space = expected_space.clone();
                async move {
                    validate_worker_metadata(current.meta(), computer, expected_space.as_deref())?;
                    supervisor
                        .verify_worker_epoch(
                            computer,
                            expected_space.as_deref(),
                            epoch,
                            &expected_pvc,
                        )
                        .await
                }
            })
            .await?;
        }
        Ok(())
    }

    /// Creates the short-lived transfer credential Secret once.
    async fn ensure_transfer_secret(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        desired: &Secret,
    ) -> Result<(), Error> {
        let name = desired.name_any();
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self.secrets.get_opt(&name).await.map_err(backend_error)?;
            if let Some(secret) = &current {
                validate_secret_owner(secret, computer, space_id)?;
                if managed_role(secret.meta())? != ManagedRole::Transfer {
                    return Err(Error::Conflict(
                        "the transfer Secret ownership changed".to_owned(),
                    ));
                }
                if secret.data != desired.data {
                    return Err(Error::Conflict(
                        "the transfer Secret already exists with different credentials".to_owned(),
                    ));
                }
                self.verify_worker_epoch(computer, space_id, epoch, pvc)
                    .await?;
                return Ok(());
            }
            self.verify_worker_epoch(computer, space_id, epoch, pvc)
                .await?;
            self.assert_live()?;
            match self.secrets.create(&PostParams::default(), desired).await {
                Ok(_) => return Ok(()),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    /// Creates the transfer Job once with create-only semantics.
    async fn create_transfer_job(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        job: &Job,
    ) -> Result<(), Error> {
        let (kind, generation) = transfer::transfer_job_parts(&job.name_any(), computer)
            .ok_or_else(|| Error::Conflict("Job name is not canonical".to_owned()))?;
        self.verify_worker_epoch(computer, space_id, epoch, pvc)
            .await?;
        self.assert_live()?;
        match self.jobs.create(&PostParams::default(), job).await {
            Ok(_) => Ok(()),
            Err(error) if is_conflict(&error) => {
                let existing = self
                    .jobs
                    .get(&job.name_any())
                    .await
                    .map_err(backend_error)?;
                validate_worker_metadata(existing.meta(), computer, space_id)?;
                let expected = generation.to_string();
                if managed_role(existing.meta())? != ManagedRole::Transfer
                    || !job_uses_pvc(&existing, &pvc_name(computer))
                    || existing
                        .meta()
                        .labels
                        .as_ref()
                        .and_then(|labels| labels.get(kind.generation_label()))
                        .map(String::as_str)
                        != Some(expected.as_str())
                {
                    return Err(Error::Conflict(
                        "the transfer Job identity does not match its generation".to_owned(),
                    ));
                }
                Ok(())
            }
            Err(error) => Err(backend_error(error)),
        }
    }

    /// Creates a fresh PVC for one restore, refusing to overwrite any PVC.
    async fn create_restore_pvc(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        image: &str,
        public_host: Option<&str>,
        generation: u64,
    ) -> Result<PersistentVolumeClaim, Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get_opt(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            if let Some(pvc) = current {
                validate_pvc_owner(&pvc, computer, space_id)?;
                if pvc_transfer_generation(&pvc, TransferKind::Restore)? == generation {
                    return Ok(pvc);
                }
                return Err(Error::Conflict(
                    "a Worker PVC already exists for this Computer".to_owned(),
                ));
            }
            if let Some(space_id) = space_id {
                self.ensure_space_epoch(space_id, epoch).await?;
            }
            let desired =
                self.restore_pvc_object(computer, space_id, image, public_host, epoch, generation);
            self.assert_live()?;
            match self.pvcs.create(&PostParams::default(), &desired).await {
                Ok(pvc) => return Ok(pvc),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn update_pvc_reset_state(
        &self,
        computer: &str,
        expected: &PersistentVolumeClaim,
        state: ResetState,
        generation: Option<u64>,
    ) -> Result<PersistentVolumeClaim, Error> {
        let expected_space = pvc_space(expected);
        let expected_generation = pvc_reset_generation(expected)?;
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            validate_pvc_owner(&current, computer, expected_space.as_deref())?;
            ensure_same_uid(&current, expected)?;
            if pvc_reset_generation(&current)? != expected_generation {
                return Err(Error::Conflict(
                    "the reset generation changed during the update".to_owned(),
                ));
            }
            let current_generation = pvc_reset_generation(&current)?;
            if pvc_reset_state(&current)? == Some(state)
                && generation.is_none_or(|generation| current_generation == generation)
            {
                return Ok(current);
            }
            let resource_version = resource_version(current.meta())?;
            let mut annotations = json!({ RESET_STATE_ANNOTATION: state.as_str() });
            if let Some(generation) = generation {
                annotations[RESET_GENERATION_ANNOTATION] = json!(generation.to_string());
            }
            let patch = json!({
                "apiVersion": "v1",
                "kind": "PersistentVolumeClaim",
                "metadata": {
                    "name": pvc_name(computer),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "annotations": annotations,
                }
            });
            self.assert_live()?;
            match self
                .pvcs
                .patch(
                    &pvc_name(computer),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(pvc) => return Ok(pvc),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    /// Writes one restore state annotation with a generation CAS.
    async fn update_pvc_restore_state(
        &self,
        computer: &str,
        expected: &PersistentVolumeClaim,
        state: TransferState,
    ) -> Result<PersistentVolumeClaim, Error> {
        let expected_space = pvc_space(expected);
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            validate_pvc_owner(&current, computer, expected_space.as_deref())?;
            ensure_same_uid(&current, expected)?;
            ensure_pvc_generations_unchanged(&current, expected)?;
            if pvc_restore_state(&current)? == Some(state) {
                return Ok(current);
            }
            let resource_version = resource_version(current.meta())?;
            let patch = json!({
                "apiVersion": "v1",
                "kind": "PersistentVolumeClaim",
                "metadata": {
                    "name": pvc_name(computer),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "annotations": { RESTORE_STATE_ANNOTATION: state.as_str() },
                }
            });
            self.assert_live()?;
            match self
                .pvcs
                .patch(
                    &pvc_name(computer),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(pvc) => return Ok(pvc),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn set_pvc_intent(
        &self,
        computer: &str,
        pvc: &PersistentVolumeClaim,
        annotation: &str,
        generation: Option<u64>,
    ) -> Result<PersistentVolumeClaim, Error> {
        let required =
            Duration::from_secs(APISERVER_REQUEST_TIMEOUT_SECS + INTENT_WINDOW_MARGIN_SECS);
        let window = Duration::from_secs(self.config.intent_window_seconds());
        for _ in 0..EPOCH_ATTEMPTS {
            let started = tokio::time::Instant::now();
            let timestamp = (self.unix_clock)();
            let value = if intent_is_generation_scoped(annotation) {
                let generation = generation.ok_or_else(|| {
                    Error::Internal("a generation intent needs a generation".to_owned())
                })?;
                format!("{timestamp}:{generation}")
            } else {
                timestamp.to_string()
            };
            let prepared = self
                .patch_pvc_intent(computer, pvc, Some((annotation, Some(&value))), None)
                .await?;
            let elapsed = started.elapsed();
            if elapsed <= self.config.intent_preparation_budget()
                && window.saturating_sub(elapsed) >= required
            {
                return Ok(prepared);
            }
        }
        Err(Error::PreparationTimeout)
    }

    async fn clear_pvc_intent(
        &self,
        computer: &str,
        pvc: &PersistentVolumeClaim,
        annotation: &str,
    ) -> Result<PersistentVolumeClaim, Error> {
        let expected_value = pvc
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(annotation))
            .cloned();
        if annotation == RESTORE_INTENT_ANNOTATION && expected_value.is_some() {
            // Record what the restore Job and Pod show before the intent is
            // cleared, so a legacy PVC (created before `neha.restore-state`
            // existed) keeps evidence if its Job later disappears. Ignore the
            // returned PVC: the clear below must keep this call's exact
            // expected intent value so a newer concurrent intent written
            // during the state CAS survives.
            self.reconcile_restore_state(computer, pvc_space(pvc).as_deref(), pvc)
                .await?;
        }
        match expected_value {
            Some(value) => {
                self.patch_pvc_intent(computer, pvc, Some((annotation, None)), Some(&value))
                    .await
            }
            None => self.patch_pvc_intent(computer, pvc, None, None).await,
        }
    }

    async fn resolve_pvc_intent(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
        annotation: &str,
        resource_committed: bool,
    ) -> Result<PersistentVolumeClaim, Error> {
        let current = self
            .pvcs
            .get(&pvc_name(computer))
            .await
            .map_err(backend_error)?;
        validate_pvc_owner(&current, computer, space_id)?;
        ensure_same_uid(&current, pvc)?;
        ensure_pvc_generations_unchanged(&current, pvc)?;
        let Some(value) = current
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(annotation))
        else {
            return Ok(current);
        };
        if resource_committed {
            return Ok(current);
        }
        let (timestamp, generation) = parse_intent(annotation, value)?;
        if intent_is_generation_scoped(annotation)
            && generation != Some(pvc_intent_generation(&current, annotation)?)
        {
            return self.clear_pvc_intent(computer, &current, annotation).await;
        }
        // Unix seconds are truncated, so equality must remain unresolved; only
        // an age strictly greater than the window is safe to clear.
        if (self.unix_clock)().saturating_sub(timestamp)
            <= i64::try_from(self.config.intent_window_seconds()).unwrap_or(i64::MAX)
        {
            return Err(Error::UnresolvedOperation);
        }
        self.clear_pvc_intent(computer, &current, annotation).await
    }

    async fn resolve_pvc_intents(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
        pod: Option<&Pod>,
        job: Option<&Job>,
    ) -> Result<PersistentVolumeClaim, Error> {
        self.resolve_pvc_intents_with(computer, space_id, pvc, pod, job, None)
            .await
    }

    /// Resolves PVC intents while treating one transfer kind as already
    /// committed, used when a same-generation retry repairs a missing Secret
    /// or Job whose intent is still present.
    async fn resolve_pvc_intents_with(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
        pod: Option<&Pod>,
        job: Option<&Job>,
        repairing: Option<TransferKind>,
    ) -> Result<PersistentVolumeClaim, Error> {
        let generation = pvc_reset_generation(pvc)?;
        let pod_committed = pod
            .is_some_and(|pod| committed_worker_pod(pod, computer, space_id, &pvc_name(computer)));
        let job_committed = job.is_some_and(|job| {
            committed_reset_job(job, computer, space_id, &pvc_name(computer), generation)
        });
        let pvc = self
            .resolve_pvc_intent(
                computer,
                space_id,
                pvc,
                START_INTENT_ANNOTATION,
                pod_committed,
            )
            .await?;
        let pvc = self
            .resolve_pvc_intent(
                computer,
                space_id,
                &pvc,
                RESET_INTENT_ANNOTATION,
                job_committed,
            )
            .await?;
        let pvc = self
            .resolve_transfer_intent(
                computer,
                space_id,
                &pvc,
                TransferKind::Archive,
                repairing == Some(TransferKind::Archive),
            )
            .await?;
        self.resolve_transfer_intent(
            computer,
            space_id,
            &pvc,
            TransferKind::Restore,
            repairing == Some(TransferKind::Restore),
        )
        .await
    }

    /// Resolves one archive or restore intent left behind by an interrupted
    /// operation.
    ///
    /// A committed active Job keeps its intent until that Job ends (the caller
    /// then reports a conflict). A committed terminal Job clears its intent at
    /// once, because the create this intent guarded has already finished. With
    /// no Job yet, the intent stays unresolved until its window expires.
    /// Clearing a restore intent reconciles `neha.restore-state` first (see
    /// [`Self::clear_pvc_intent`]), so a legacy PVC from before that annotation
    /// existed keeps its restore evidence for every write path.
    async fn resolve_transfer_intent(
        &self,
        computer: &str,
        space_id: Option<&str>,
        pvc: &PersistentVolumeClaim,
        kind: TransferKind,
        assume_committed: bool,
    ) -> Result<PersistentVolumeClaim, Error> {
        let annotation = kind.intent_annotation();
        let current = self
            .pvcs
            .get(&pvc_name(computer))
            .await
            .map_err(backend_error)?;
        validate_pvc_owner(&current, computer, space_id)?;
        ensure_same_uid(&current, pvc)?;
        ensure_pvc_generations_unchanged(&current, pvc)?;
        let Some(value) = current
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(annotation))
            .cloned()
        else {
            return Ok(current);
        };
        let (timestamp, intent_generation) = parse_intent(annotation, &value)?;
        let recorded = pvc_transfer_generation(&current, kind)?;
        if intent_generation.is_some_and(|generation| generation != recorded) {
            return self.clear_pvc_intent(computer, &current, annotation).await;
        }
        if assume_committed {
            return Ok(current);
        }
        let job = if recorded > 0 {
            let name = transfer::transfer_job_name(kind, computer, recorded);
            match self.jobs.get_opt(&name).await.map_err(backend_error)? {
                Some(job) => {
                    validate_worker_metadata(job.meta(), computer, space_id)?;
                    let expected = recorded.to_string();
                    if managed_role(job.meta())? != ManagedRole::Transfer
                        || !job_uses_pvc(&job, &pvc_name(computer))
                        || job
                            .meta()
                            .labels
                            .as_ref()
                            .and_then(|labels| labels.get(kind.generation_label()))
                            .map(String::as_str)
                            != Some(expected.as_str())
                    {
                        return Err(Error::Conflict(
                            "the transfer Job identity does not match its generation".to_owned(),
                        ));
                    }
                    Some(job)
                }
                None => None,
            }
        } else {
            None
        };
        match job {
            Some(job) if job_is_active(&job) => Ok(current),
            Some(_) => self.clear_pvc_intent(computer, &current, annotation).await,
            None => {
                if (self.unix_clock)().saturating_sub(timestamp)
                    <= i64::try_from(self.config.intent_window_seconds()).unwrap_or(i64::MAX)
                {
                    return Err(Error::UnresolvedOperation);
                }
                self.clear_pvc_intent(computer, &current, annotation).await
            }
        }
    }

    /// Writes one intent annotation and keeps `neha.has-intent=1` in step.
    ///
    /// Without an annotation change this synchronizes the label with the
    /// annotations that are already present (used for N-1 PVCs and stray
    /// labels). Setting any intent adds the label; clearing the last remaining
    /// intent removes it in the same patch. The annotation write and the label
    /// are one resourceVersion-guarded merge patch, so no crash can leave an
    /// intent invisible to the periodic label query.
    ///
    /// Clearing an intent with `expected_value` only removes that annotation
    /// when its current value still equals the exact timestamp this operation
    /// wrote. A delayed old Leader therefore cannot erase a newer intent that
    /// the current Leader wrote in the meantime; the resourceVersion CAS in the
    /// same patch makes the check atomic with the write.
    async fn patch_pvc_intent(
        &self,
        computer: &str,
        expected: &PersistentVolumeClaim,
        annotation: Option<(&str, Option<&str>)>,
        expected_value: Option<&str>,
    ) -> Result<PersistentVolumeClaim, Error> {
        let expected_space = pvc_space(expected);
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            validate_pvc_owner(&current, computer, expected_space.as_deref())?;
            ensure_same_uid(&current, expected)?;
            ensure_pvc_generations_unchanged(&current, expected)?;
            let annotations = current.metadata.annotations.clone().unwrap_or_default();
            let mut effective_annotation = annotation;
            if let (Some((key, None)), Some(expected_value)) = (annotation, expected_value)
                && annotations.get(key).map(String::as_str) != Some(expected_value)
            {
                // A newer intent (or no intent) is present: keep it and only
                // synchronize the label with the annotations that exist now.
                effective_annotation = None;
            }
            let mut present =
                INTENT_ANNOTATIONS.map(|annotation| annotations.contains_key(annotation));
            if let Some((key, value)) = effective_annotation
                && let Some(index) = INTENT_ANNOTATIONS
                    .iter()
                    .position(|candidate| *candidate == key)
            {
                present[index] = value.is_some();
            }
            let desired_label = present.iter().any(|present| *present).then_some("1");
            let mut archive_present = annotations.contains_key(ARCHIVE_INTENT_ANNOTATION);
            let mut restore_present = annotations.contains_key(RESTORE_INTENT_ANNOTATION);
            if let Some((key, value)) = effective_annotation {
                if key == ARCHIVE_INTENT_ANNOTATION {
                    archive_present = value.is_some();
                }
                if key == RESTORE_INTENT_ANNOTATION {
                    restore_present = value.is_some();
                }
            }
            let transfer_intent_present = archive_present || restore_present;
            let current_label = current
                .metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get(INTENT_LABEL))
                .map(String::as_str);
            let annotation_matches = effective_annotation
                .is_none_or(|(key, value)| annotations.get(key).map(String::as_str) == value);
            if annotation_matches
                && current_label == desired_label
                && (!transfer_intent_present || pvc_has_transfer_label(&current))
            {
                self.assert_live()?;
                return Ok(current);
            }
            let resource_version = resource_version(current.meta())?;
            let mut labels = json!({ INTENT_LABEL: desired_label });
            if transfer_intent_present {
                labels[TRANSFER_LABEL] = json!("1");
            }
            let mut metadata = json!({
                "name": pvc_name(computer),
                "namespace": self.config.namespace(),
                "resourceVersion": resource_version,
                "labels": labels,
            });
            if let Some((key, value)) = effective_annotation {
                metadata["annotations"] = json!({ key: value });
            }
            let patch = json!({
                "apiVersion": "v1",
                "kind": "PersistentVolumeClaim",
                "metadata": metadata,
            });
            self.assert_live()?;
            match self
                .pvcs
                .patch(
                    &pvc_name(computer),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(pvc) => {
                    if let Some((key, None)) = effective_annotation {
                        tracing::info!(
                            target: "neha::supervisor",
                            event = "supervisor.intent_cleared",
                            computer,
                            annotation = key,
                            space = expected_space.as_deref().unwrap_or_default(),
                            "Supervisor cleared a Worker intent"
                        );
                    }
                    return Ok(pvc);
                }
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn mark_space_purged(&self, space_id: &str, epoch: u64) -> Result<(), Error> {
        let purged_at = (self.unix_clock)();
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .config_maps
                .get_opt(&config_map_name(space_id))
                .await
                .map_err(backend_error)?;
            if let Some(config_map) = current {
                validate_space_config_map(&config_map, space_id)?;
                ensure_epoch_not_regressed(config_map_epoch(&config_map)?, epoch)?;
                let resource_version = resource_version(config_map.meta())?;
                let patch = json!({
                    "apiVersion": "v1",
                    "kind": "ConfigMap",
                    "metadata": {
                        "name": config_map_name(space_id),
                        "namespace": self.config.namespace(),
                        "resourceVersion": resource_version,
                        "labels": { PURGE_PENDING_LABEL: "1" },
                    },
                    "data": {
                        EPOCH_ANNOTATION: epoch.to_string(),
                        PURGED_DATA_KEY: "true",
                        PURGED_AT_DATA_KEY: purged_at.to_string(),
                        PURGED_CLEANED_DATA_KEY: Value::Null,
                    }
                });
                self.assert_live()?;
                match self
                    .config_maps
                    .patch(
                        &config_map_name(space_id),
                        &PatchParams::default(),
                        &Patch::Merge(&patch),
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let mut desired = self.config_map_object(space_id, epoch);
                desired
                    .metadata
                    .labels
                    .get_or_insert_with(BTreeMap::new)
                    .insert(PURGE_PENDING_LABEL.to_owned(), "1".to_owned());
                let data = desired.data.get_or_insert_with(BTreeMap::new);
                data.insert(PURGED_DATA_KEY.to_owned(), "true".to_owned());
                data.insert(PURGED_AT_DATA_KEY.to_owned(), purged_at.to_string());
                self.assert_live()?;
                match self
                    .config_maps
                    .create(&PostParams::default(), &desired)
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn ensure_space_epoch(&self, space_id: &str, epoch: u64) -> Result<(), Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .config_maps
                .get_opt(&config_map_name(space_id))
                .await
                .map_err(backend_error)?;
            if let Some(config_map) = current {
                validate_space_config_map(&config_map, space_id)?;
                ensure_epoch_not_regressed(config_map_epoch(&config_map)?, epoch)?;
                if config_map_epoch(&config_map)? == epoch {
                    return Ok(());
                }
                let resource_version = resource_version(config_map.meta())?;
                let patch = json!({
                    "apiVersion": "v1",
                    "kind": "ConfigMap",
                    "metadata": {
                        "name": config_map_name(space_id),
                        "namespace": self.config.namespace(),
                        "resourceVersion": resource_version,
                    },
                    "data": { EPOCH_ANNOTATION: epoch.to_string() }
                });
                self.assert_live()?;
                match self
                    .config_maps
                    .patch(
                        &config_map_name(space_id),
                        &PatchParams::default(),
                        &Patch::Merge(&patch),
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let desired = self.config_map_object(space_id, epoch);
                self.assert_live()?;
                match self
                    .config_maps
                    .create(&PostParams::default(), &desired)
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn ensure_pvc_epoch(
        &self,
        computer: &str,
        epoch: u64,
        expected: &PersistentVolumeClaim,
    ) -> Result<PersistentVolumeClaim, Error> {
        let expected_space = pvc_space(expected);
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
                if is_not_found(&error) {
                    Error::Conflict("the Worker PVC disappeared".to_owned())
                } else {
                    backend_error(error)
                }
            })?;
            validate_pvc_owner(&current, computer, expected_space.as_deref())?;
            ensure_same_uid(&current, expected)?;
            ensure_epoch_not_regressed(pvc_epoch(&current)?, epoch)?;
            if pvc_epoch(&current)? == epoch {
                return Ok(current);
            }
            let resource_version = resource_version(current.meta())?;
            let patch = json!({
                "apiVersion": "v1",
                "kind": "PersistentVolumeClaim",
                "metadata": {
                    "name": pvc_name(computer),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "annotations": { EPOCH_ANNOTATION: epoch.to_string() }
                }
            });
            self.assert_live()?;
            match self
                .pvcs
                .patch(
                    &pvc_name(computer),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(pvc) => return Ok(pvc),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn ensure_token_secret(
        &self,
        computer: &str,
        space_id: Option<&str>,
        token: &str,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
    ) -> Result<(), Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .secrets
                .get_opt(&secret_name(computer))
                .await
                .map_err(backend_error)?;
            if let Some(secret) = &current {
                validate_secret_owner(secret, computer, space_id)?;
            }
            self.verify_worker_epoch(computer, space_id, epoch, pvc)
                .await?;
            if let Some(secret) = current {
                let mut desired = self.secret_object(computer, space_id, token);
                desired.metadata.resource_version = resource_version(secret.meta())?.into();
                self.assert_live()?;
                match self
                    .secrets
                    .patch(
                        &secret_name(computer),
                        &PatchParams::default(),
                        &Patch::Merge(&desired),
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let desired = self.secret_object(computer, space_id, token);
                self.assert_live()?;
                match self.secrets.create(&PostParams::default(), &desired).await {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }

    async fn all_pods_using_pvc(&self, computer: &str) -> Result<Vec<Pod>, Error> {
        let claim = pvc_name(computer);
        let labeled = self
            .pods
            .list(&ListParams::default().labels(&computer_selector(computer)))
            .await
            .map_err(backend_error)?
            .items;
        let cached = self.cache.pods_using_claim(&claim);
        Ok(self
            .resolve_cached_pods(labeled, cached)
            .await?
            .into_iter()
            .filter(|pod| pod_uses_pvc(pod, &claim))
            .collect())
    }

    async fn occupying_pods(
        &self,
        computer: &str,
        terminal_job_uids: &[String],
    ) -> Result<Vec<Pod>, Error> {
        Ok(self
            .all_pods_using_pvc(computer)
            .await?
            .into_iter()
            .filter(|pod| pod_occupies_pvc(pod, &pvc_name(computer), terminal_job_uids))
            .collect())
    }

    async fn delete_terminal_job_resources(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        job: &Job,
        request_started: tokio::time::Instant,
    ) -> Result<(), Error> {
        let job_uid = job
            .meta()
            .uid
            .clone()
            .ok_or_else(|| Error::Internal("a reset Job has no uid".to_owned()))?;
        let child_pods: Vec<Pod> = self
            .all_pods_using_pvc(computer)
            .await?
            .into_iter()
            .filter(|pod| pod_owned_by(pod, &job_uid))
            .collect();
        for pod in child_pods {
            if !pod_is_terminal(&pod) || !pod_owned_by(&pod, &job_uid) {
                continue;
            }
            let supervisor = self.clone();
            let pvc = pvc.clone();
            let space = space_id.map(str::to_owned);
            delete_observed_retry(&self.pods, &pod, self, move |current: &Pod| {
                let current = current.clone();
                let supervisor = supervisor.clone();
                let pvc = pvc.clone();
                let space = space.clone();
                async move {
                    validate_pod_owner(&current, computer, space.as_deref())?;
                    supervisor
                        .verify_worker_epoch(computer, space.as_deref(), epoch, &pvc)
                        .await
                }
            })
            .await?;
        }
        let supervisor = self.clone();
        let pvc = pvc.clone();
        let space = space_id.map(str::to_owned);
        delete_observed_retry(&self.jobs, job, self, move |current: &Job| {
            let current = current.clone();
            let supervisor = supervisor.clone();
            let pvc = pvc.clone();
            let space = space.clone();
            async move {
                validate_worker_metadata(current.meta(), computer, space.as_deref())?;
                supervisor
                    .verify_worker_epoch(computer, space.as_deref(), epoch, &pvc)
                    .await
            }
        })
        .await?;
        let deadline = request_started + REQUEST_BUDGET;
        loop {
            self.assert_live()?;
            let job_gone = match self
                .jobs
                .get_opt(&job.name_any())
                .await
                .map_err(backend_error)?
            {
                None => true,
                Some(current) => {
                    ensure_same_uid(&current, job)?;
                    false
                }
            };
            let children_gone = !self
                .all_pods_using_pvc(computer)
                .await?
                .iter()
                .any(|pod| pod_owned_by(pod, &job_uid));
            if job_gone && children_gone {
                return Ok(());
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(Error::Conflict(
                    "the previous reset Job or child Pod is still terminating".to_owned(),
                ));
            }
            self.leader
                .wait_until_or_lost((now + Duration::from_millis(25)).min(deadline))
                .await?;
        }
    }

    /// Deletes one terminal reset Job or transfer Job, including transfer
    /// credential Secrets no longer needed after the Job ended.
    async fn delete_terminal_owned_job(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        job: &Job,
        request_started: tokio::time::Instant,
    ) -> Result<(), Error> {
        if managed_role(job.meta())? == ManagedRole::Transfer {
            self.delete_terminal_transfer_job(computer, space_id, epoch, pvc, job, request_started)
                .await
        } else {
            self.delete_terminal_job_resources(computer, space_id, epoch, pvc, job, request_started)
                .await
        }
    }

    async fn delete_terminal_transfer_job(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        job: &Job,
        request_started: tokio::time::Instant,
    ) -> Result<(), Error> {
        let (_, generation) = transfer::transfer_job_parts(&job.name_any(), computer)
            .ok_or_else(|| Error::Conflict("Job name is not canonical".to_owned()))?;
        self.delete_terminal_job_resources(computer, space_id, epoch, pvc, job, request_started)
            .await?;
        let secret_name = transfer::transfer_secret_name(computer, generation);
        if let Some(secret) = self
            .secrets
            .get_opt(&secret_name)
            .await
            .map_err(backend_error)?
        {
            validate_secret_owner(&secret, computer, space_id)?;
            validate_secret_role(&secret, ManagedRole::Transfer)?;
            let supervisor = self.clone();
            let expected_pvc = pvc.clone();
            let expected_space = space_id.map(str::to_owned);
            delete_observed_retry(&self.secrets, &secret, self, move |current: &Secret| {
                let current = current.clone();
                let supervisor = supervisor.clone();
                let expected_pvc = expected_pvc.clone();
                let expected_space = expected_space.clone();
                async move {
                    validate_worker_metadata(current.meta(), computer, expected_space.as_deref())?;
                    if managed_role(current.meta())? != ManagedRole::Transfer {
                        return Err(Error::Conflict(
                            "the transfer Secret ownership changed".to_owned(),
                        ));
                    }
                    supervisor
                        .verify_worker_epoch(
                            computer,
                            expected_space.as_deref(),
                            epoch,
                            &expected_pvc,
                        )
                        .await
                }
            })
            .await?;
        }
        Ok(())
    }

    /// Finds the Pod created by one transfer Job.
    async fn transfer_pod(&self, job: &Job, computer: &str) -> Result<Option<Pod>, Error> {
        let Some(job_uid) = job.meta().uid.clone() else {
            return Ok(None);
        };
        let mut pods: Vec<Pod> = self
            .all_pods_using_pvc(computer)
            .await?
            .into_iter()
            .filter(|pod| pod_owned_by(pod, &job_uid))
            .collect();
        pods.sort_by_key(|pod| pod.name_any());
        Ok(pods.into_iter().next())
    }

    async fn jobs_using_pvc(&self, computer: &str) -> Result<Vec<Job>, Error> {
        let claim = pvc_name(computer);
        let labeled = self
            .jobs
            .list(&ListParams::default().labels(&computer_selector(computer)))
            .await
            .map_err(backend_error)?
            .items;
        let cached = self.cache.jobs_using_claim(&claim);
        Ok(self
            .resolve_cached_jobs(labeled, cached)
            .await?
            .into_iter()
            .filter(|job| job_uses_pvc(job, &claim))
            .collect())
    }

    async fn worker_job_candidates(&self, computer: &str) -> Result<Vec<Job>, Error> {
        let prefixes = [
            format!("neha-clean-{computer}-"),
            format!("{ARCHIVE_JOB_PREFIX}{computer}-"),
            format!("{RESTORE_JOB_PREFIX}{computer}-"),
        ];
        let claim = pvc_name(computer);
        let labeled = self
            .jobs
            .list(&ListParams::default().labels(&computer_selector(computer)))
            .await
            .map_err(backend_error)?
            .items;
        let mut cached = self.cache.jobs_using_claim(&claim);
        for prefix in &prefixes {
            cached.extend(self.cache.jobs_with_prefix(prefix));
        }
        Ok(self
            .resolve_cached_jobs(labeled, cached)
            .await?
            .into_iter()
            .filter(|job| {
                job_uses_pvc(job, &claim)
                    || prefixes
                        .iter()
                        .any(|prefix| job.name_any().starts_with(prefix.as_str()))
                    || job
                        .meta()
                        .labels
                        .as_ref()
                        .and_then(|labels| labels.get(COMPUTER_LABEL))
                        .is_some_and(|label| label == computer)
            })
            .collect())
    }

    /// Merges the authoritative label query with cached candidates.
    ///
    /// A candidate that the label query did not return is re-read by name.
    /// This confirms a foreign object before it blocks an operation and drops
    /// an object that a lagging watch still reports after its deletion.
    ///
    /// Contract boundary: labeled (Neha-owned) objects are strongly consistent
    /// through the label query. Unlabeled foreign objects are discovered
    /// through the Reflector cache; an object created after the last delivered
    /// watch event and before the next one is not discovered until that event
    /// arrives (milliseconds on a healthy watch; a promoted Leader resyncs the
    /// cache before serving). The previous whole-namespace list also raced
    /// with creates that landed after its snapshot, so this is the accepted
    /// eventual-consistency boundary of the hybrid read rather than a
    /// regression; no full-namespace list is restored for it.
    async fn resolve_cached_pods(
        &self,
        listed: Vec<Pod>,
        cached: Vec<Pod>,
    ) -> Result<Vec<Pod>, Error> {
        let mut pods: BTreeMap<String, Pod> = listed
            .into_iter()
            .map(|pod| (pod.name_any(), pod))
            .collect();
        for pod in cached {
            let name = pod.name_any();
            if pods.contains_key(&name) {
                continue;
            }
            if let Some(current) = self.pods.get_opt(&name).await.map_err(backend_error)? {
                pods.insert(name, current);
            }
        }
        Ok(pods.into_values().collect())
    }

    async fn resolve_cached_jobs(
        &self,
        listed: Vec<Job>,
        cached: Vec<Job>,
    ) -> Result<Vec<Job>, Error> {
        let mut jobs: BTreeMap<String, Job> = listed
            .into_iter()
            .map(|job| (job.name_any(), job))
            .collect();
        for job in cached {
            let name = job.name_any();
            if jobs.contains_key(&name) {
                continue;
            }
            if let Some(current) = self.jobs.get_opt(&name).await.map_err(backend_error)? {
                jobs.insert(name, current);
            }
        }
        Ok(jobs.into_values().collect())
    }

    async fn space_pods(&self, space_id: &str) -> Result<Vec<Pod>, Error> {
        Ok(self
            .pods
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    async fn space_secrets(&self, space_id: &str) -> Result<Vec<Secret>, Error> {
        Ok(self
            .secrets
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    async fn space_jobs(&self, space_id: &str) -> Result<Vec<Job>, Error> {
        Ok(self
            .jobs
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    async fn space_pvcs(&self, space_id: &str) -> Result<Vec<PersistentVolumeClaim>, Error> {
        Ok(self
            .pvcs
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    async fn delete_pod_and_wait(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        observed: &Pod,
        request_started: tokio::time::Instant,
    ) -> Result<(), Error> {
        let supervisor = self.clone();
        let pvc = pvc.clone();
        let space = space_id.map(str::to_owned);
        delete_observed_retry(&self.pods, observed, self, move |current: &Pod| {
            let current = current.clone();
            let supervisor = supervisor.clone();
            let pvc = pvc.clone();
            let space = space.clone();
            async move {
                validate_pod_owner(&current, computer, space.as_deref())?;
                supervisor
                    .verify_worker_epoch(computer, space.as_deref(), epoch, &pvc)
                    .await
            }
        })
        .await?;
        let deadline = request_started + REQUEST_BUDGET;
        loop {
            self.assert_live()?;
            match self
                .pods
                .get_opt(&pod_name(computer))
                .await
                .map_err(backend_error)?
            {
                None => return Ok(()),
                Some(current) => ensure_same_uid(&current, observed)?,
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(Error::Conflict("previous Pod still terminating".to_owned()));
            }
            self.leader
                .wait_until_or_lost((now + Duration::from_millis(25)).min(deadline))
                .await?;
        }
    }

    async fn wait_for_jobs_gone(
        &self,
        jobs: &[Job],
        request_started: tokio::time::Instant,
    ) -> Result<(), Error> {
        let deadline = request_started + REQUEST_BUDGET;
        loop {
            self.assert_live()?;
            let mut waiting = false;
            for job in jobs {
                if let Some(current) = self
                    .jobs
                    .get_opt(&job.name_any())
                    .await
                    .map_err(backend_error)?
                {
                    ensure_same_uid(&current, job)?;
                    waiting = true;
                }
            }
            if !waiting {
                return Ok(());
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(Error::Conflict(
                    "a previous reset Job is still terminating".to_owned(),
                ));
            }
            self.leader
                .wait_until_or_lost((now + Duration::from_millis(25)).min(deadline))
                .await?;
        }
    }

    async fn wait_for_pods_gone(
        &self,
        pods: &[Pod],
        request_started: tokio::time::Instant,
    ) -> Result<(), Error> {
        let deadline = request_started + REQUEST_BUDGET;
        loop {
            self.assert_live()?;
            let mut waiting = false;
            for pod in pods {
                if let Some(current) = self
                    .pods
                    .get_opt(&pod.name_any())
                    .await
                    .map_err(backend_error)?
                {
                    ensure_same_uid(&current, pod)?;
                    waiting = true;
                }
            }
            if !waiting {
                return Ok(());
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(Error::Conflict(
                    "a previous Worker or cleanup Pod is still terminating".to_owned(),
                ));
            }
            self.leader
                .wait_until_or_lost((now + Duration::from_millis(25)).min(deadline))
                .await?;
        }
    }

    fn config_map_object(&self, space_id: &str, epoch: u64) -> ConfigMap {
        ConfigMap {
            metadata: ObjectMeta {
                name: Some(config_map_name(space_id)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(BTreeMap::from([(
                    SPACE_LABEL.to_owned(),
                    space_id.to_owned(),
                )])),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([(
                EPOCH_ANNOTATION.to_owned(),
                epoch.to_string(),
            )])),
            ..ConfigMap::default()
        }
    }

    fn pvc_object(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
        epoch: u64,
    ) -> PersistentVolumeClaim {
        let mut annotations = BTreeMap::from([
            (EPOCH_ANNOTATION.to_owned(), epoch.to_string()),
            (IMAGE_ANNOTATION.to_owned(), image.to_owned()),
        ]);
        if let Some(public_host) = public_host {
            annotations.insert(PUBLIC_HOST_ANNOTATION.to_owned(), public_host.to_owned());
        }
        PersistentVolumeClaim {
            metadata: ObjectMeta {
                name: Some(pvc_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_labels(computer, space_id)),
                annotations: Some(annotations),
                ..ObjectMeta::default()
            },
            spec: Some(PersistentVolumeClaimSpec {
                access_modes: Some(vec!["ReadWriteOnce".to_owned()]),
                resources: Some(VolumeResourceRequirements {
                    requests: Some(BTreeMap::from([(
                        "storage".to_owned(),
                        Quantity(self.config.worker_storage_size().to_owned()),
                    )])),
                    ..VolumeResourceRequirements::default()
                }),
                storage_class_name: self.config.storage_class().map(str::to_owned),
                volume_mode: Some("Filesystem".to_owned()),
                ..PersistentVolumeClaimSpec::default()
            }),
            ..PersistentVolumeClaim::default()
        }
    }

    fn restore_pvc_object(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
        epoch: u64,
        generation: u64,
    ) -> PersistentVolumeClaim {
        let mut pvc = self.pvc_object(computer, space_id, image, public_host, epoch);
        let annotations = pvc.metadata.annotations.get_or_insert_with(BTreeMap::new);
        annotations.insert(
            transfer::RESTORE_GENERATION_ANNOTATION.to_owned(),
            generation.to_string(),
        );
        annotations.insert(
            RESTORE_STATE_ANNOTATION.to_owned(),
            TransferState::Running.as_str().to_owned(),
        );
        pvc.metadata
            .labels
            .get_or_insert_with(BTreeMap::new)
            .insert(TRANSFER_LABEL.to_owned(), "1".to_owned());
        pvc
    }

    fn secret_object(&self, computer: &str, space_id: Option<&str>, token: &str) -> Secret {
        Secret {
            metadata: ObjectMeta {
                name: Some(secret_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_role_labels(computer, space_id, WORKER_ROLE)),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([(
                "token".to_owned(),
                k8s_openapi::ByteString(token.as_bytes().to_vec()),
            )])),
            string_data: None,
            type_: Some("Opaque".to_owned()),
            immutable: None,
        }
    }

    fn transfer_secret_object(
        &self,
        computer: &str,
        space_id: Option<&str>,
        generation: u64,
        url: &str,
        headers: &str,
    ) -> Secret {
        Secret {
            metadata: ObjectMeta {
                name: Some(transfer::transfer_secret_name(computer, generation)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_role_labels(computer, space_id, TRANSFER_ROLE)),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([
                (
                    XFER_URL_KEY.to_owned(),
                    k8s_openapi::ByteString(url.as_bytes().to_vec()),
                ),
                (
                    XFER_HEADERS_KEY.to_owned(),
                    k8s_openapi::ByteString(headers.as_bytes().to_vec()),
                ),
            ])),
            string_data: None,
            type_: Some("Opaque".to_owned()),
            immutable: None,
        }
    }

    fn worker_pod(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
    ) -> Pod {
        let public_host = public_host.unwrap_or_default();
        Pod {
            metadata: ObjectMeta {
                name: Some(pod_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_role_labels(computer, space_id, WORKER_ROLE)),
                ..ObjectMeta::default()
            },
            spec: Some(PodSpec {
                automount_service_account_token: Some(false),
                containers: vec![Container {
                    name: "worker".to_owned(),
                    image: Some(image.to_owned()),
                    image_pull_policy: Some("IfNotPresent".to_owned()),
                    working_dir: Some("/workspace".to_owned()),
                    env: Some(worker_environment(
                        computer,
                        public_host,
                        self.config.space_url(),
                        self.config.worker_orphan_disconnect_seconds(),
                        self.config.worker_egress_proxy.as_deref(),
                        &self.config.worker_no_proxy,
                    )),
                    resources: Some(worker_resource_requirements(&self.config)),
                    security_context: Some(container_security_context()),
                    volume_mounts: Some(vec![
                        VolumeMount {
                            name: "workspace".to_owned(),
                            mount_path: "/workspace".to_owned(),
                            read_only: Some(false),
                            ..VolumeMount::default()
                        },
                        VolumeMount {
                            name: "tmp".to_owned(),
                            mount_path: "/tmp".to_owned(),
                            read_only: Some(false),
                            ..VolumeMount::default()
                        },
                        VolumeMount {
                            name: "shm".to_owned(),
                            mount_path: "/dev/shm".to_owned(),
                            read_only: Some(false),
                            ..VolumeMount::default()
                        },
                    ]),
                    ..Container::default()
                }],
                volumes: Some(vec![
                    Volume {
                        name: "workspace".to_owned(),
                        persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                            claim_name: pvc_name(computer),
                            read_only: Some(false),
                        }),
                        ..Volume::default()
                    },
                    Volume {
                        name: "tmp".to_owned(),
                        empty_dir: Some(EmptyDirVolumeSource {
                            medium: Some("Memory".to_owned()),
                            size_limit: Some(Quantity("256Mi".to_owned())),
                        }),
                        ..Volume::default()
                    },
                    // Chromium prefers /dev/shm, and Kubernetes' default is
                    // also 64 MiB. A Worker that keeps `--disable-dev-shm-usage`
                    // still runs; this gives it the same room the Supervisor
                    // gives a Docker Worker.
                    Volume {
                        name: "shm".to_owned(),
                        empty_dir: Some(EmptyDirVolumeSource {
                            medium: Some("Memory".to_owned()),
                            size_limit: Some(Quantity("256Mi".to_owned())),
                        }),
                        ..Volume::default()
                    },
                ]),
                restart_policy: Some("Never".to_owned()),
                runtime_class_name: self.config.runtime_class().map(str::to_owned),
                security_context: Some(pod_security_context()),
                ..PodSpec::default()
            }),
            status: None,
        }
    }

    fn cleanup_job(&self, computer: &str, space_id: Option<&str>, generation: u64) -> Job {
        let labels = reset_job_labels(computer, space_id, generation);
        Job {
            metadata: ObjectMeta {
                name: Some(reset_job_name(computer, generation)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(labels.clone()),
                ..ObjectMeta::default()
            },
            spec: Some(k8s_openapi::api::batch::v1::JobSpec {
                backoff_limit: Some(0),
                ttl_seconds_after_finished: None,
                template: PodTemplateSpec {
                    metadata: Some(ObjectMeta {
                        labels: Some(labels),
                        ..ObjectMeta::default()
                    }),
                    spec: Some(PodSpec {
                        automount_service_account_token: Some(false),
                        containers: vec![Container {
                            name: "cleanup".to_owned(),
                            image: Some(self.config.cleanup_image().to_owned()),
                            command: Some(vec![
                                "/bin/sh".to_owned(),
                                "-c".to_owned(),
                                "find /workspace -mindepth 1 -maxdepth 1 -exec rm -rf -- {} +"
                                    .to_owned(),
                            ]),
                            resources: Some(cleanup_resource_requirements()),
                            security_context: Some(container_security_context()),
                            volume_mounts: Some(vec![VolumeMount {
                                name: "workspace".to_owned(),
                                mount_path: "/workspace".to_owned(),
                                read_only: Some(false),
                                ..VolumeMount::default()
                            }]),
                            ..Container::default()
                        }],
                        volumes: Some(vec![Volume {
                            name: "workspace".to_owned(),
                            persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                                claim_name: pvc_name(computer),
                                read_only: Some(false),
                            }),
                            ..Volume::default()
                        }]),
                        restart_policy: Some("Never".to_owned()),
                        runtime_class_name: self.config.runtime_class().map(str::to_owned),
                        security_context: Some(pod_security_context()),
                        ..PodSpec::default()
                    }),
                },
                ..k8s_openapi::api::batch::v1::JobSpec::default()
            }),
            status: None,
        }
    }

    /// Builds one archive or restore Job.
    ///
    /// The Job runs with the same sandboxing as a Worker Pod. It mounts the
    /// Workspace PVC (`/workspace`, read-only for archive) and the short-lived
    /// credential Secret (`/run/neha-xfer`, read-only). The presigned URL and
    /// signed headers exist only inside the Secret, never in args, environment,
    /// or annotations.
    ///
    /// Archive Jobs use the Supervisor's current Worker image rather than the
    /// PVC's `neha.image` annotation: a silent Worker that stopped before an
    /// upgrade still points at an older image that predates
    /// `--internal-archive-pack`, while the current Worker image always carries
    /// the transfer subcommand. Restore Jobs use the requested image, which is
    /// also recorded on the fresh PVC for the later Worker start. Worker
    /// create/start image semantics are unchanged.
    ///
    /// `activeDeadlineSeconds` is 30 minutes for archive (matching the Space's
    /// archive timeout) and 5 minutes minus a small margin for restore
    /// (matching `RESTORE_TIMEOUT`). `ttlSecondsAfterFinished` stays unset so
    /// Space can read the terminal Job and its Pod metadata until it calls
    /// `DELETE /v1/workers/{id}`.
    fn transfer_job(
        &self,
        kind: TransferKind,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        generation: u64,
        sha256: Option<&str>,
    ) -> Job {
        let labels = transfer_job_labels(kind, computer, space_id, generation);
        let workspace_read_only = kind == TransferKind::Archive;
        let mut environment = vec![EnvVar {
            name: XFER_DIR_ENV.to_owned(),
            value: Some(XFER_MOUNT_PATH.to_owned()),
            ..EnvVar::default()
        }];
        if let Some(sha256) = sha256 {
            environment.push(EnvVar {
                name: XFER_SHA256_ENV.to_owned(),
                value: Some(sha256.to_owned()),
                ..EnvVar::default()
            });
        }
        Job {
            metadata: ObjectMeta {
                name: Some(transfer::transfer_job_name(kind, computer, generation)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(labels.clone()),
                ..ObjectMeta::default()
            },
            spec: Some(k8s_openapi::api::batch::v1::JobSpec {
                active_deadline_seconds: Some(kind.active_deadline_seconds()),
                backoff_limit: Some(0),
                ttl_seconds_after_finished: None,
                template: PodTemplateSpec {
                    metadata: Some(ObjectMeta {
                        labels: Some(labels),
                        ..ObjectMeta::default()
                    }),
                    spec: Some(PodSpec {
                        automount_service_account_token: Some(false),
                        containers: vec![Container {
                            name: "transfer".to_owned(),
                            image: Some(image.to_owned()),
                            image_pull_policy: Some("IfNotPresent".to_owned()),
                            command: Some(vec![
                                WORKER_BINARY.to_owned(),
                                kind.worker_arg().to_owned(),
                            ]),
                            env: Some(environment),
                            resources: Some(transfer_resource_requirements()),
                            security_context: Some(container_security_context()),
                            volume_mounts: Some(vec![
                                VolumeMount {
                                    name: "workspace".to_owned(),
                                    mount_path: "/workspace".to_owned(),
                                    read_only: Some(workspace_read_only),
                                    ..VolumeMount::default()
                                },
                                VolumeMount {
                                    name: "xfer".to_owned(),
                                    mount_path: XFER_MOUNT_PATH.to_owned(),
                                    read_only: Some(true),
                                    ..VolumeMount::default()
                                },
                            ]),
                            ..Container::default()
                        }],
                        volumes: Some(vec![
                            Volume {
                                name: "workspace".to_owned(),
                                persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                                    claim_name: pvc_name(computer),
                                    read_only: Some(workspace_read_only),
                                }),
                                ..Volume::default()
                            },
                            Volume {
                                name: "xfer".to_owned(),
                                secret: Some(SecretVolumeSource {
                                    secret_name: Some(transfer::transfer_secret_name(
                                        computer, generation,
                                    )),
                                    default_mode: None,
                                    items: None,
                                    optional: Some(false),
                                }),
                                ..Volume::default()
                            },
                        ]),
                        restart_policy: Some("Never".to_owned()),
                        runtime_class_name: self.config.runtime_class().map(str::to_owned),
                        security_context: Some(pod_security_context()),
                        ..PodSpec::default()
                    }),
                },
                ..k8s_openapi::api::batch::v1::JobSpec::default()
            }),
            status: None,
        }
    }
}

/// The Worker Pod resource boundary.
///
/// Requests keep every Worker in the `Burstable` QoS class instead of
/// `BestEffort`, and limits cap CPU, memory, and ephemeral storage so one
/// tenant cannot exhaust a node. The memory-backed `/tmp` and `/dev/shm`
/// emptyDirs count inside the memory limit. Every resource carries an
/// explicit request and limit, so the namespace LimitRange's `defaultRequest`
/// never fills a managed Pod and can never push a request above its limit.
fn worker_resource_requirements(config: &Config) -> ResourceRequirements {
    ResourceRequirements {
        claims: None,
        requests: Some(BTreeMap::from([
            (
                "cpu".to_owned(),
                Quantity(config.worker_cpu_request().to_owned()),
            ),
            (
                "memory".to_owned(),
                Quantity(config.worker_memory_request().to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(config.worker_ephemeral_storage_limit().to_owned()),
            ),
        ])),
        limits: Some(BTreeMap::from([
            (
                "cpu".to_owned(),
                Quantity(config.worker_cpu_limit().to_owned()),
            ),
            (
                "memory".to_owned(),
                Quantity(config.worker_memory_limit().to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(config.worker_ephemeral_storage_limit().to_owned()),
            ),
        ])),
    }
}

/// The cleanup Job resource boundary.
///
/// A reset only deletes entries under `/workspace`, so its Job must not
/// reserve a Worker-sized scheduling slot. It also sets every request and
/// limit explicitly so the LimitRange defaults never participate.
fn cleanup_resource_requirements() -> ResourceRequirements {
    ResourceRequirements {
        claims: None,
        requests: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity("50m".to_owned())),
            ("memory".to_owned(), Quantity("64Mi".to_owned())),
            ("ephemeral-storage".to_owned(), Quantity("128Mi".to_owned())),
        ])),
        limits: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity("200m".to_owned())),
            ("memory".to_owned(), Quantity("128Mi".to_owned())),
            ("ephemeral-storage".to_owned(), Quantity("128Mi".to_owned())),
        ])),
    }
}

/// The transfer Job resource boundary.
///
/// Archive and restore stream one tar.gz through the Worker image, so they get
/// a light independent reservation instead of a Worker-sized slot: 100m CPU
/// and 128Mi memory requested, at most 1 CPU and 1Gi memory, with 128Mi
/// ephemeral-storage requested and the LimitRange ceiling of 1Gi as the limit.
/// Every resource sets both a request and a limit so the namespace LimitRange
/// defaults never apply and no request can exceed its own limit.
fn transfer_resource_requirements() -> ResourceRequirements {
    ResourceRequirements {
        claims: None,
        requests: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity(TRANSFER_CPU_REQUEST.to_owned())),
            (
                "memory".to_owned(),
                Quantity(TRANSFER_MEMORY_REQUEST.to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(TRANSFER_EPHEMERAL_STORAGE_REQUEST.to_owned()),
            ),
        ])),
        limits: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity(TRANSFER_CPU_LIMIT.to_owned())),
            (
                "memory".to_owned(),
                Quantity(TRANSFER_MEMORY_LIMIT.to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(TRANSFER_EPHEMERAL_STORAGE_LIMIT.to_owned()),
            ),
        ])),
    }
}

fn worker_environment(
    computer: &str,
    public_host: &str,
    space_url: &str,
    orphan_disconnect_seconds: Option<u64>,
    egress_proxy: Option<&str>,
    configured_no_proxy: &[String],
) -> Vec<EnvVar> {
    let mut environment = vec![
        EnvVar {
            name: "NEHA_WORKER_SPACE_URL".to_owned(),
            value: Some(space_url.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_SPACE_URL".to_owned(),
            value: Some(space_url.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_WORKER_HOST".to_owned(),
            value: Some(public_host.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_PUBLIC_HOST".to_owned(),
            value: Some(public_host.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_WORKER_COMPUTER".to_owned(),
            value: Some(computer.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_WORKER_TOKEN".to_owned(),
            value: None,
            value_from: Some(EnvVarSource {
                secret_key_ref: Some(SecretKeySelector {
                    name: secret_name(computer),
                    key: "token".to_owned(),
                    optional: None,
                }),
                ..EnvVarSource::default()
            }),
        },
        EnvVar {
            name: "NEHA_WORKER_WORKSPACE".to_owned(),
            value: Some("/workspace".to_owned()),
            ..EnvVar::default()
        },
    ];
    if let Some(seconds) = orphan_disconnect_seconds {
        environment.push(EnvVar {
            name: WORKER_ORPHAN_DISCONNECT_ENV.to_owned(),
            value: Some(seconds.to_string()),
            ..EnvVar::default()
        });
    }
    if let Some(proxy) = egress_proxy
        .map(str::trim)
        .filter(|proxy| !proxy.is_empty())
    {
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            environment.push(EnvVar {
                name: name.to_owned(),
                value: Some(proxy.to_owned()),
                ..EnvVar::default()
            });
        }
        let no_proxy = worker_no_proxy(space_url, configured_no_proxy);
        for name in ["NO_PROXY", "no_proxy"] {
            environment.push(EnvVar {
                name: name.to_owned(),
                value: Some(no_proxy.clone()),
                ..EnvVar::default()
            });
        }
    }
    environment
}

/// Builds the `NO_PROXY` bypass list for ordinary Worker Pods.
///
/// The loopback names, the in-cluster Gateway host (with any IPv6 brackets
/// stripped), and the configured entries are merged without duplicates while
/// keeping their first-seen order.
fn worker_no_proxy(space_url: &str, configured: &[String]) -> String {
    let mut entries: Vec<String> = Vec::new();
    let mut push = |entry: &str| {
        if !entry.is_empty() && !entries.iter().any(|existing| existing == entry) {
            entries.push(entry.to_owned());
        }
    };
    for loopback in ["localhost", "127.0.0.1", "::1"] {
        push(loopback);
    }
    if let Some(host) = url::Url::parse(space_url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
    {
        push(host.trim_matches(['[', ']']));
    }
    for entry in configured {
        push(entry.trim());
    }
    entries.join(",")
}

fn container_security_context() -> SecurityContext {
    SecurityContext {
        allow_privilege_escalation: Some(false),
        capabilities: Some(Capabilities {
            add: None,
            drop: Some(vec!["ALL".to_owned()]),
        }),
        privileged: Some(false),
        read_only_root_filesystem: Some(true),
        run_as_group: Some(10001),
        run_as_non_root: Some(true),
        run_as_user: Some(10001),
        ..SecurityContext::default()
    }
}

fn pod_security_context() -> PodSecurityContext {
    PodSecurityContext {
        fs_group: Some(10001),
        run_as_group: Some(10001),
        run_as_non_root: Some(true),
        run_as_user: Some(10001),
        seccomp_profile: Some(SeccompProfile {
            type_: "RuntimeDefault".to_owned(),
            localhost_profile: None,
        }),
        ..PodSecurityContext::default()
    }
}

fn worker_labels(computer: &str, space_id: Option<&str>) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::from([
        (WORKER_LABEL.to_owned(), "1".to_owned()),
        (COMPUTER_LABEL.to_owned(), computer.to_owned()),
    ]);
    if let Some(space_id) = space_id {
        labels.insert(SPACE_LABEL.to_owned(), space_id.to_owned());
    }
    labels
}

fn worker_role_labels(
    computer: &str,
    space_id: Option<&str>,
    role: &str,
) -> BTreeMap<String, String> {
    let mut labels = worker_labels(computer, space_id);
    labels.insert(transfer::ROLE_LABEL.to_owned(), role.to_owned());
    labels
}

fn reset_job_labels(
    computer: &str,
    space_id: Option<&str>,
    generation: u64,
) -> BTreeMap<String, String> {
    let mut labels = worker_role_labels(computer, space_id, WORKER_ROLE);
    labels.insert(RESET_GENERATION_LABEL.to_owned(), generation.to_string());
    labels
}

fn transfer_job_labels(
    kind: TransferKind,
    computer: &str,
    space_id: Option<&str>,
    generation: u64,
) -> BTreeMap<String, String> {
    let mut labels = worker_role_labels(computer, space_id, TRANSFER_ROLE);
    labels.insert(kind.generation_label().to_owned(), generation.to_string());
    labels
}

fn reset_job_name(computer: &str, generation: u64) -> String {
    format!("neha-clean-{computer}-g{generation}")
}

fn space_selector(space_id: &str) -> String {
    format!("{WORKER_LABEL}=1,{SPACE_LABEL}={space_id}")
}

fn transfer_selector() -> String {
    format!("{WORKER_LABEL}=1,{}={TRANSFER_ROLE}", transfer::ROLE_LABEL)
}

fn transfer_pvc_selector() -> String {
    format!("{WORKER_LABEL}=1,{TRANSFER_LABEL}=1")
}

fn computer_selector(computer: &str) -> String {
    format!("{COMPUTER_LABEL}={computer}")
}

fn intent_selector() -> String {
    format!("{INTENT_LABEL}=1")
}

fn purge_pending_selector() -> String {
    format!("{PURGE_PENDING_LABEL}=1")
}

fn pod_name(computer: &str) -> String {
    format!("neha-worker-{computer}")
}

fn pvc_name(computer: &str) -> String {
    format!("neha-ws-{computer}")
}

fn secret_name(computer: &str) -> String {
    format!("neha-tok-{computer}")
}

fn config_map_name(space_id: &str) -> String {
    format!("neha-space-epoch-{space_id}")
}

fn computer_from_name(name: &str) -> Result<String, Error> {
    name.strip_prefix("neha-ws-")
        .map(str::to_owned)
        .ok_or_else(|| Error::Internal("a Worker PVC has an invalid name".to_owned()))
}

fn pod_image(pod: &Pod) -> Option<String> {
    pod.spec
        .as_ref()
        .and_then(|spec| spec.containers.first())
        .and_then(|container| container.image.clone())
}

/// Whether an observed Worker Pod may be adopted instead of recreated.
///
/// A Pod already on the requested image is adopted as before. A Pod from a
/// previous image is adopted only while it is `Running`: recreating a live
/// Worker would destroy in-flight work, but a `Pending` Pod (for example one
/// stuck in `ImagePullBackOff`) must be replaced so a new `NEHA_WORKER_IMAGE`
/// can take effect. Terminating and terminal Pods are always replaced.
fn pod_takeoverable(pod: &Pod, image: &str) -> bool {
    pod.metadata.deletion_timestamp.is_none()
        && !pod_is_terminal(pod)
        && (pod_image(pod).as_deref() == Some(image) || pod_is_running(pod))
}

fn pod_is_running(pod: &Pod) -> bool {
    matches!(
        pod.status
            .as_ref()
            .and_then(|status| status.phase.as_deref()),
        Some("Running")
    )
}

/// Records the one case where an adopted Pod's image is not the requested one.
fn log_pod_takeover(pod: &Pod, computer: &str, requested_image: &str) {
    let Some(running_image) = pod_image(pod) else {
        return;
    };
    if running_image == requested_image {
        return;
    }
    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.worker.takeover",
        worker = %computer,
        pod = %pod.name_any(),
        running_image = %running_image,
        requested_image = %requested_image,
        "adopting a running Worker Pod from a previous image"
    );
}

fn pod_uses_pvc(pod: &Pod, claim_name: &str) -> bool {
    pod_claim_names(pod).iter().any(|claim| claim == claim_name)
}

fn pod_occupies_pvc(pod: &Pod, claim_name: &str, terminal_job_uids: &[String]) -> bool {
    if !pod_uses_pvc(pod, claim_name) {
        return false;
    }
    if pod.metadata.deletion_timestamp.is_some() {
        return true;
    }
    if pod_is_terminal(pod) {
        return !pod_owned_by_any(pod, terminal_job_uids);
    }
    true
}

fn pod_is_terminal(pod: &Pod) -> bool {
    matches!(
        pod.status
            .as_ref()
            .and_then(|status| status.phase.as_deref()),
        Some("Succeeded" | "Failed")
    )
}

fn pod_owned_by(pod: &Pod, uid: &str) -> bool {
    pod.metadata
        .owner_references
        .as_ref()
        .is_some_and(|owners| {
            owners
                .iter()
                .any(|owner| job_owner_reference(owner) && owner.uid == uid)
        })
}

fn pod_owned_by_any(pod: &Pod, uids: &[String]) -> bool {
    pod.metadata
        .owner_references
        .as_ref()
        .is_some_and(|owners| {
            owners
                .iter()
                .any(|owner| job_owner_reference(owner) && uids.contains(&owner.uid))
        })
}

fn job_owner_reference(
    owner: &k8s_openapi::apimachinery::pkg::apis::meta::v1::OwnerReference,
) -> bool {
    owner.api_version == "batch/v1" && owner.kind == "Job" && owner.controller == Some(true)
}

fn is_owned_worker_job(job: &Job, computer: &str, space_id: Option<&str>) -> bool {
    if !worker_space(job.meta(), computer).is_ok_and(|space| space.as_deref() == space_id) {
        return false;
    }
    match managed_role(job.meta()) {
        Ok(ManagedRole::Worker) => true,
        Ok(ManagedRole::Transfer) => validate_managed_job_identity(job.meta(), computer).is_ok(),
        Err(_) => false,
    }
}

/// Names the active Job that blocks a Worker lifecycle operation.
///
/// The same PVC is mounted by reset Jobs and archive/restore transfer Jobs, so
/// the conflict names which kind still occupies the Worker.
fn active_job_conflict(jobs: &[Job]) -> Option<Error> {
    let mut transfer_active = false;
    let mut any_active = false;
    for job in jobs.iter().filter(|job| job_is_active(job)) {
        any_active = true;
        if managed_role(job.meta()).ok() == Some(ManagedRole::Transfer) {
            transfer_active = true;
        }
    }
    if !any_active {
        return None;
    }
    Some(Error::Conflict(if transfer_active {
        "a transfer Job is already running for this Worker".to_owned()
    } else {
        "a reset Job still occupies this Worker".to_owned()
    }))
}

fn terminal_job_uids(jobs: &[Job]) -> Vec<String> {
    jobs.iter()
        .filter(|job| job_is_complete(job) || job_is_failed(job))
        .filter_map(|job| job.meta().uid.clone())
        .collect()
}

fn job_uses_pvc(job: &Job, claim_name: &str) -> bool {
    job_claim_names(job).iter().any(|claim| claim == claim_name)
}

fn job_condition_true(job: &Job, condition_type: &str) -> bool {
    job.status
        .as_ref()
        .and_then(|status| status.conditions.as_ref())
        .is_some_and(|conditions| {
            conditions
                .iter()
                .any(|condition| condition.type_ == condition_type && condition.status == "True")
        })
}

fn job_is_complete(job: &Job) -> bool {
    job_condition_true(job, "Complete")
}

fn job_is_failed(job: &Job) -> bool {
    job_condition_true(job, "Failed")
}

fn job_is_active(job: &Job) -> bool {
    (!job_is_complete(job) && !job_is_failed(job))
        || job
            .status
            .as_ref()
            .and_then(|status| status.active)
            .is_some_and(|active| active > 0)
}

fn pvc_epoch(pvc: &PersistentVolumeClaim) -> Result<u64, Error> {
    pvc.metadata
        .annotations
        .as_ref()
        .and_then(|annotations| annotations.get(EPOCH_ANNOTATION))
        .map_or(Ok(0), |value| {
            value
                .parse()
                .map_err(|_| Error::Internal("the Worker PVC epoch is invalid".to_owned()))
        })
}

fn pvc_reset_state(pvc: &PersistentVolumeClaim) -> Result<Option<ResetState>, Error> {
    let Some(value) = pvc
        .metadata
        .annotations
        .as_ref()
        .and_then(|annotations| annotations.get(RESET_STATE_ANNOTATION))
    else {
        return Ok(None);
    };
    match value.as_str() {
        "none" => Ok(Some(ResetState::None)),
        "running" => Ok(Some(ResetState::Running)),
        "complete" => Ok(Some(ResetState::Complete)),
        "failed" => Ok(Some(ResetState::Failed)),
        _ => Err(Error::Internal(
            "the Worker reset state is invalid".to_owned(),
        )),
    }
}

fn pvc_restore_state(pvc: &PersistentVolumeClaim) -> Result<Option<TransferState>, Error> {
    let Some(value) = pvc
        .metadata
        .annotations
        .as_ref()
        .and_then(|annotations| annotations.get(RESTORE_STATE_ANNOTATION))
    else {
        return Ok(None);
    };
    match value.as_str() {
        "none" => Ok(None),
        "running" => Ok(Some(TransferState::Running)),
        "complete" => Ok(Some(TransferState::Complete)),
        "failed" => Ok(Some(TransferState::Failed)),
        _ => Err(Error::Internal(
            "the Worker restore state is invalid".to_owned(),
        )),
    }
}

fn pvc_reset_generation(pvc: &PersistentVolumeClaim) -> Result<u64, Error> {
    pvc.metadata
        .annotations
        .as_ref()
        .and_then(|annotations| annotations.get(RESET_GENERATION_ANNOTATION))
        .map_or(Ok(0), |value| {
            value
                .parse()
                .map_err(|_| Error::Internal("the Worker reset generation is invalid".to_owned()))
        })
}

fn pvc_transfer_generation(pvc: &PersistentVolumeClaim, kind: TransferKind) -> Result<u64, Error> {
    pvc.metadata
        .annotations
        .as_ref()
        .and_then(|annotations| annotations.get(kind.generation_annotation()))
        .map_or(Ok(0), |value| {
            value.parse().map_err(|_| {
                Error::Internal(
                    match kind {
                        TransferKind::Archive => "the Worker archive generation is invalid",
                        TransferKind::Restore => "the Worker restore generation is invalid",
                    }
                    .to_owned(),
                )
            })
        })
}

fn pvc_intent_generation(pvc: &PersistentVolumeClaim, annotation: &str) -> Result<u64, Error> {
    match annotation {
        RESET_INTENT_ANNOTATION => pvc_reset_generation(pvc),
        ARCHIVE_INTENT_ANNOTATION => pvc_transfer_generation(pvc, TransferKind::Archive),
        RESTORE_INTENT_ANNOTATION => pvc_transfer_generation(pvc, TransferKind::Restore),
        _ => Err(Error::Internal(
            "the Worker intent annotation is invalid".to_owned(),
        )),
    }
}

fn ensure_pvc_generations_unchanged(
    current: &PersistentVolumeClaim,
    expected: &PersistentVolumeClaim,
) -> Result<(), Error> {
    if pvc_reset_generation(current)? != pvc_reset_generation(expected)?
        || pvc_transfer_generation(current, TransferKind::Archive)?
            != pvc_transfer_generation(expected, TransferKind::Archive)?
        || pvc_transfer_generation(current, TransferKind::Restore)?
            != pvc_transfer_generation(expected, TransferKind::Restore)?
    {
        return Err(Error::Conflict(
            "a Worker generation changed during the operation".to_owned(),
        ));
    }
    Ok(())
}

fn intent_is_generation_scoped(annotation: &str) -> bool {
    matches!(
        annotation,
        RESET_INTENT_ANNOTATION | ARCHIVE_INTENT_ANNOTATION | RESTORE_INTENT_ANNOTATION
    )
}

/// The restore state a Worker PVC's annotations and transfer Job imply.
///
/// `recorded` is the durable `neha.restore-state` annotation; `job` is the
/// restore Job named by the recorded generation, if it still exists. A
/// restore Pod that reported failure counts as a failed restore even while
/// the Job condition lags. With no Job, a recorded `running` restore was
/// interrupted and failed, while a legacy PVC from before this annotation
/// existed is complete unless it still carries a restore intent (its Job
/// creation was interrupted). Callers invoke this only when the PVC records a
/// restore generation greater than zero.
fn observed_restore_state(
    recorded: Option<TransferState>,
    job: Option<&Job>,
    pod_failed: bool,
    has_intent: bool,
) -> TransferState {
    match job {
        Some(job) => {
            if job_is_failed(job) || pod_failed {
                TransferState::Failed
            } else if job_is_complete(job) {
                TransferState::Complete
            } else {
                TransferState::Running
            }
        }
        None => match recorded {
            Some(TransferState::Complete) => TransferState::Complete,
            Some(TransferState::Failed) => TransferState::Failed,
            Some(TransferState::Running) => TransferState::Failed,
            None | Some(TransferState::None) => {
                if has_intent {
                    TransferState::Failed
                } else {
                    TransferState::Complete
                }
            }
        },
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().try_into().unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn has_pvc_intent(pvc: &PersistentVolumeClaim) -> bool {
    pvc.metadata
        .annotations
        .as_ref()
        .is_some_and(|annotations| {
            INTENT_ANNOTATIONS
                .iter()
                .any(|annotation| annotations.contains_key(*annotation))
        })
}

fn pvc_has_intent(pvc: &PersistentVolumeClaim, kind: TransferKind) -> bool {
    pvc.metadata
        .annotations
        .as_ref()
        .is_some_and(|annotations| annotations.contains_key(kind.intent_annotation()))
}

fn pvc_has_transfer_label(pvc: &PersistentVolumeClaim) -> bool {
    pvc.metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(TRANSFER_LABEL))
        .is_some_and(|value| value == "1")
}

/// Whether a transfer Secret is still inside the creation grace window.
///
/// A missing `creationTimestamp` (only possible from a malformed API response
/// or a test fixture) is treated as young so credentials are never discarded
/// on absent age evidence.
fn transfer_secret_within_creation_grace(secret: &Secret, now: i64) -> bool {
    let Some(created) = secret.metadata.creation_timestamp.as_ref() else {
        return true;
    };
    let age = now.saturating_sub(created.0.as_second());
    age <= i64::try_from(TRANSFER_SECRET_CREATION_GRACE_SECONDS).unwrap_or(i64::MAX)
}

fn parse_intent(annotation: &str, value: &str) -> Result<(i64, Option<u64>), Error> {
    if intent_is_generation_scoped(annotation) {
        if let Some((timestamp, generation)) = value.split_once(':') {
            let timestamp = timestamp
                .parse::<i64>()
                .map_err(|_| Error::Internal("a Worker intent is invalid".to_owned()))?;
            let generation = generation
                .parse::<u64>()
                .map_err(|_| Error::Internal("a Worker intent is invalid".to_owned()))?;
            Ok((timestamp, Some(generation)))
        } else {
            value
                .parse::<i64>()
                .map(|timestamp| (timestamp, None))
                .map_err(|_| Error::Internal("a Worker intent is invalid".to_owned()))
        }
    } else {
        value
            .parse::<i64>()
            .map(|timestamp| (timestamp, None))
            .map_err(|_| Error::Internal("a Worker start intent is invalid".to_owned()))
    }
}

fn committed_worker_pod(pod: &Pod, computer: &str, space_id: Option<&str>, pvc: &str) -> bool {
    pod.name_any() == pod_name(computer)
        && validate_pod_owner(pod, computer, space_id).is_ok()
        && pod_uses_pvc(pod, pvc)
}

fn committed_reset_job(
    job: &Job,
    computer: &str,
    space_id: Option<&str>,
    pvc: &str,
    generation: u64,
) -> bool {
    job.name_any() == reset_job_name(computer, generation)
        && validate_worker_metadata(job.meta(), computer, space_id).is_ok()
        && job_uses_pvc(job, pvc)
        && job
            .meta()
            .labels
            .as_ref()
            .and_then(|labels| labels.get(RESET_GENERATION_LABEL))
            .map(String::as_str)
            == Some(generation.to_string().as_str())
}

fn config_map_epoch(config_map: &ConfigMap) -> Result<u64, Error> {
    config_map
        .data
        .as_ref()
        .and_then(|data| data.get(EPOCH_ANNOTATION))
        .map_or(Ok(0), |value| {
            value
                .parse()
                .map_err(|_| Error::Internal("the Space epoch is invalid".to_owned()))
        })
}

fn pvc_space(pvc: &PersistentVolumeClaim) -> Option<String> {
    pvc.metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(SPACE_LABEL))
        .filter(|value| !value.is_empty())
        .cloned()
}

fn resource_space(metadata: &ObjectMeta) -> Option<String> {
    metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(SPACE_LABEL))
        .filter(|value| !value.is_empty())
        .cloned()
}

fn reconciled_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = canonical_worker_computer(metadata)?;
    validate_worker_metadata(metadata, &computer, Some(space_id))?;
    Ok(computer)
}

fn canonical_worker(metadata: &ObjectMeta) -> Result<(String, Option<String>), Error> {
    let computer = canonical_worker_computer(metadata)?;
    let space = worker_space(metadata, &computer)?;
    Ok((computer, space))
}

fn canonical_worker_computer(metadata: &ObjectMeta) -> Result<String, Error> {
    let computer = worker_computer(metadata)?;
    let parsed = uuid::Uuid::parse_str(&computer)
        .map_err(|_| Error::Conflict("Worker Computer label is invalid".to_owned()))?;
    if parsed.to_string() != computer {
        return Err(Error::Conflict(
            "Worker Computer label is not canonical".to_owned(),
        ));
    }
    Ok(computer)
}

fn reconciled_intent_pvc_computer(metadata: &ObjectMeta) -> Result<String, Error> {
    let computer = canonical_worker_computer(metadata)?;
    worker_space(metadata, &computer)?;
    if metadata.name.as_deref() != Some(pvc_name(&computer).as_str()) {
        return Err(Error::Conflict("PVC name is not canonical".to_owned()));
    }
    Ok(computer)
}

fn label_value<'a>(metadata: &'a ObjectMeta, key: &str) -> &'a str {
    metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(key))
        .map(String::as_str)
        .unwrap_or("-")
}

fn reconciled_pvc_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    if metadata.name.as_deref() != Some(pvc_name(&computer).as_str()) {
        return Err(Error::Conflict("PVC name is not canonical".to_owned()));
    }
    Ok(computer)
}

fn reconciled_secret_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    let name = metadata.name.as_deref().unwrap_or_default();
    if name == secret_name(&computer) {
        if managed_role(metadata)? != ManagedRole::Worker {
            return Err(Error::Conflict("Secret role is not canonical".to_owned()));
        }
        return Ok(computer);
    }
    if transfer::transfer_secret_generation(name, &computer).is_some() {
        if managed_role(metadata)? != ManagedRole::Transfer {
            return Err(Error::Conflict("Secret role is not canonical".to_owned()));
        }
        return Ok(computer);
    }
    Err(Error::Conflict("Secret name is not canonical".to_owned()))
}

fn reconciled_pod_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    match managed_role(metadata)? {
        ManagedRole::Worker => {
            if metadata.name.as_deref() != Some(pod_name(&computer).as_str()) {
                return Err(Error::Conflict("Pod name is not canonical".to_owned()));
            }
        }
        ManagedRole::Transfer => {
            let name = metadata
                .name
                .as_deref()
                .ok_or_else(|| Error::Conflict("Pod name is not canonical".to_owned()))?;
            if !transfer_pod_owner_canonical(metadata, &computer, name) {
                return Err(Error::Conflict("Pod name is not canonical".to_owned()));
            }
        }
    }
    Ok(computer)
}

fn reconciled_job_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    validate_reconciled_job_name(metadata, &computer)?;
    Ok(computer)
}

fn validate_reconciled_job_name(metadata: &ObjectMeta, computer: &str) -> Result<(), Error> {
    validate_managed_job_identity(metadata, computer).map(|_| ())
}

fn validate_reconciled_pvc(
    pvc: &PersistentVolumeClaim,
    space_id: &str,
    computer: &str,
) -> Result<(), Error> {
    if reconciled_pvc_computer(pvc.meta(), space_id)? != computer {
        return Err(Error::Conflict("PVC ownership changed".to_owned()));
    }
    Ok(())
}

fn validate_reconciled_secret(
    secret: &Secret,
    space_id: &str,
    computer: &str,
) -> Result<(), Error> {
    if reconciled_secret_computer(secret.meta(), space_id)? != computer {
        return Err(Error::Conflict("Secret ownership changed".to_owned()));
    }
    Ok(())
}

fn validate_reconciled_pod(pod: &Pod, space_id: &str, computer: &str) -> Result<(), Error> {
    if reconciled_pod_computer(pod.meta(), space_id)? != computer {
        return Err(Error::Conflict("Pod ownership changed".to_owned()));
    }
    Ok(())
}

fn validate_reconciled_job(job: &Job, space_id: &str, computer: &str) -> Result<(), Error> {
    if reconciled_job_computer(job.meta(), space_id)? != computer {
        return Err(Error::Conflict("Job ownership changed".to_owned()));
    }
    Ok(())
}

fn ensure_epoch_not_regressed(recorded: u64, requested: u64) -> Result<(), Error> {
    if requested < recorded {
        return Err(Error::Conflict(format!(
            "epoch {requested} is older than the recorded epoch {recorded}"
        )));
    }
    Ok(())
}

/// Reads the managed role label; an N-1 resource without the label is a Worker.
fn managed_role(metadata: &ObjectMeta) -> Result<ManagedRole, Error> {
    match metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(transfer::ROLE_LABEL))
        .map(String::as_str)
    {
        None | Some(WORKER_ROLE) => Ok(ManagedRole::Worker),
        Some(TRANSFER_ROLE) => Ok(ManagedRole::Transfer),
        Some(_) => Err(Error::Conflict("Worker role label is invalid".to_owned())),
    }
}

fn validate_secret_role(secret: &Secret, expected: ManagedRole) -> Result<(), Error> {
    if managed_role(secret.meta())? != expected {
        return Err(Error::Conflict("Secret role is not canonical".to_owned()));
    }
    Ok(())
}

/// Parses a canonical reset Job name for one Computer.
fn reset_generation(name: &str, computer: &str) -> Option<u64> {
    let prefix = format!("neha-clean-{computer}-g");
    let suffix = name.strip_prefix(&prefix)?;
    let generation = suffix.parse::<u64>().ok()?;
    (generation.to_string() == suffix).then_some(generation)
}

/// Validates a reset, archive, or restore Job name, role, and generation label.
fn validate_managed_job_identity(
    metadata: &ObjectMeta,
    computer: &str,
) -> Result<ManagedRole, Error> {
    let name = metadata
        .name
        .as_deref()
        .ok_or_else(|| Error::Conflict("Job name is not canonical".to_owned()))?;
    if let Some(generation) = reset_generation(name, computer) {
        if managed_role(metadata)? != ManagedRole::Worker {
            return Err(Error::Conflict("Job role is not canonical".to_owned()));
        }
        let expected = generation.to_string();
        if metadata
            .labels
            .as_ref()
            .and_then(|labels| labels.get(RESET_GENERATION_LABEL))
            .map(String::as_str)
            != Some(expected.as_str())
        {
            return Err(Error::Conflict(
                "Job generation label is not canonical".to_owned(),
            ));
        }
        return Ok(ManagedRole::Worker);
    }
    if let Some((kind, generation)) = transfer::transfer_job_parts(name, computer) {
        if managed_role(metadata)? != ManagedRole::Transfer {
            return Err(Error::Conflict("Job role is not canonical".to_owned()));
        }
        let expected = generation.to_string();
        if metadata
            .labels
            .as_ref()
            .and_then(|labels| labels.get(kind.generation_label()))
            .map(String::as_str)
            != Some(expected.as_str())
        {
            return Err(Error::Conflict(
                "Job generation label is not canonical".to_owned(),
            ));
        }
        return Ok(ManagedRole::Transfer);
    }
    Err(Error::Conflict("Job name is not canonical".to_owned()))
}

fn transfer_job_identity(
    metadata: &ObjectMeta,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(TransferKind, u64), Error> {
    let space = worker_space(metadata, computer)?;
    if space.as_deref() != expected_space {
        return Err(Error::Conflict("Job ownership changed".to_owned()));
    }
    let name = metadata
        .name
        .as_deref()
        .ok_or_else(|| Error::Conflict("Job name is not canonical".to_owned()))?;
    let (kind, generation) = transfer::transfer_job_parts(name, computer)
        .ok_or_else(|| Error::Conflict("Job name is not canonical".to_owned()))?;
    if validate_managed_job_identity(metadata, computer)? != ManagedRole::Transfer {
        return Err(Error::Conflict("Job role is not canonical".to_owned()));
    }
    Ok((kind, generation))
}

fn transfer_secret_identity(
    metadata: &ObjectMeta,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<u64, Error> {
    let space = worker_space(metadata, computer)?;
    if space.as_deref() != expected_space {
        return Err(Error::Conflict("Secret ownership changed".to_owned()));
    }
    let name = metadata
        .name
        .as_deref()
        .ok_or_else(|| Error::Conflict("Secret name is not canonical".to_owned()))?;
    let generation = transfer::transfer_secret_generation(name, computer)
        .ok_or_else(|| Error::Conflict("Secret name is not canonical".to_owned()))?;
    if managed_role(metadata)? != ManagedRole::Transfer {
        return Err(Error::Conflict("Secret role is not canonical".to_owned()));
    }
    Ok(generation)
}

/// Whether a transfer Pod name descends from its canonical Job.
fn transfer_pod_owner_canonical(metadata: &ObjectMeta, computer: &str, name: &str) -> bool {
    metadata.owner_references.as_ref().is_some_and(|owners| {
        owners.iter().any(|owner| {
            job_owner_reference(owner)
                && transfer::transfer_job_parts(&owner.name, computer).is_some_and(
                    |(kind, generation)| {
                        name.starts_with(&format!("{}-", kind.job_name(computer, generation)))
                    },
                )
        })
    })
}

fn transfer_pod_identity(
    metadata: &ObjectMeta,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    let space = worker_space(metadata, computer)?;
    if space.as_deref() != expected_space {
        return Err(Error::Conflict("Pod ownership changed".to_owned()));
    }
    if managed_role(metadata)? != ManagedRole::Transfer {
        return Err(Error::Conflict("Pod role is not canonical".to_owned()));
    }
    let name = metadata
        .name
        .as_deref()
        .ok_or_else(|| Error::Conflict("Pod name is not canonical".to_owned()))?;
    if !transfer_pod_owner_canonical(metadata, computer, name) {
        return Err(Error::Conflict("Pod name is not canonical".to_owned()));
    }
    Ok(())
}

fn validate_pvc_owner(
    pvc: &PersistentVolumeClaim,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    validate_worker_metadata(pvc.meta(), computer, expected_space)
}

fn validate_pod_owner(
    pod: &Pod,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    validate_worker_metadata(pod.meta(), computer, expected_space)
}

fn validate_secret_owner(
    secret: &Secret,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    validate_worker_metadata(secret.meta(), computer, expected_space)
}

fn validate_worker_metadata(
    metadata: &ObjectMeta,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    let space = worker_space(metadata, computer)?;
    validate_optional_owner(space.as_deref(), expected_space)
}

fn worker_space(metadata: &ObjectMeta, computer: &str) -> Result<Option<String>, Error> {
    let labels = metadata
        .labels
        .as_ref()
        .ok_or_else(|| Error::Conflict("Worker ownership labels are missing".to_owned()))?;
    if labels.get(WORKER_LABEL).map(String::as_str) != Some("1")
        || labels.get(COMPUTER_LABEL).map(String::as_str) != Some(computer)
    {
        return Err(Error::Conflict("Worker ownership changed".to_owned()));
    }
    // An empty space label is a malformed local Worker label, not a hosted
    // Space. Normalizing it to `None` keeps ownership checks and the
    // SpaceLocks key (`None` and `Some("")` both map to the local key) in
    // agreement, so mixed missing/empty labels cannot take the same lock
    // twice.
    Ok(labels
        .get(SPACE_LABEL)
        .filter(|value| !value.is_empty())
        .cloned())
}

fn worker_computer(metadata: &ObjectMeta) -> Result<String, Error> {
    metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(COMPUTER_LABEL))
        .cloned()
        .ok_or_else(|| Error::Conflict("Worker ownership labels are missing".to_owned()))
}

fn validate_space_config_map(config_map: &ConfigMap, space_id: &str) -> Result<(), Error> {
    if config_map
        .metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(SPACE_LABEL))
        .map(String::as_str)
        != Some(space_id)
    {
        return Err(Error::Conflict("Space epoch ownership changed".to_owned()));
    }
    Ok(())
}

fn validate_optional_owner(
    actual_space: Option<&str>,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    match (actual_space, expected_space) {
        (None, None) => Ok(()),
        (Some(actual), Some(expected)) if actual == expected => Ok(()),
        (Some(_), None) => Err(Error::BadRequest(
            "space_id is required for a hosted Worker".to_owned(),
        )),
        _ => Err(Error::Conflict("Worker ownership changed".to_owned())),
    }
}

fn ensure_same_uid<K: Resource<DynamicType = ()>>(current: &K, expected: &K) -> Result<(), Error> {
    let expected_uid =
        expected.meta().uid.clone().ok_or_else(|| {
            Error::Internal("an observed Kubernetes object has no uid".to_owned())
        })?;
    if current.meta().uid.as_deref() != Some(expected_uid.as_str()) {
        return Err(Error::Conflict(
            "the observed Kubernetes object was replaced".to_owned(),
        ));
    }
    Ok(())
}

fn resource_version(metadata: &ObjectMeta) -> Result<String, Error> {
    metadata.resource_version.clone().ok_or_else(|| {
        Error::Internal("an observed Kubernetes object has no resourceVersion".to_owned())
    })
}

fn epoch_did_not_converge() -> Error {
    Error::Conflict("epoch metadata did not converge after bounded retries".to_owned())
}

fn is_not_found(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response) if response.code == 404)
}

fn is_conflict(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response) if response.code == 409)
}

fn backend_error(error: kube::Error) -> Error {
    match error {
        kube::Error::Api(response) => Error::Kubernetes(format!(
            "HTTP {} {}: {}",
            response.code, response.reason, response.message
        )),
        other => Error::Kubernetes(other.to_string()),
    }
}

async fn delete_observed_retry<K, F, Fut>(
    api: &Api<K>,
    observed: &K,
    supervisor: &Supervisor,
    mut validate: F,
) -> Result<(), Error>
where
    K: Clone + Debug + DeserializeOwned + Serialize + Resource<DynamicType = ()> + ResourceExt,
    F: FnMut(&K) -> Fut,
    Fut: Future<Output = Result<(), Error>>,
{
    let expected_uid =
        observed.meta().uid.clone().ok_or_else(|| {
            Error::Internal("an observed Kubernetes object has no uid".to_owned())
        })?;
    let name = observed.name_any();
    for _ in 0..EPOCH_ATTEMPTS {
        let Some(current) = api.get_opt(&name).await.map_err(backend_error)? else {
            validate(observed).await?;
            return Ok(());
        };
        if current.meta().uid.as_deref() != Some(expected_uid.as_str()) {
            return Err(Error::Conflict(
                "the observed Kubernetes object was replaced".to_owned(),
            ));
        }
        validate(&current).await?;
        let params = DeleteParams {
            propagation_policy: Some(PropagationPolicy::Background),
            preconditions: Some(Preconditions {
                resource_version: Some(resource_version(current.meta())?),
                uid: current.meta().uid.clone(),
            }),
            ..DeleteParams::default()
        };
        supervisor.assert_live()?;
        match api.delete(&name, &params).await {
            Ok(_) => return Ok(()),
            Err(error) if is_not_found(&error) => continue,
            Err(error) if is_conflict(&error) => continue,
            Err(error) => return Err(backend_error(error)),
        }
    }
    Err(epoch_did_not_converge())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn resource(resources: &ResourceRequirements, section: &str, name: &str) -> String {
        let map = match section {
            "requests" => resources.requests.as_ref(),
            "limits" => resources.limits.as_ref(),
            other => panic!("unknown resource section {other}"),
        };
        map.and_then(|map| map.get(name))
            .map(|quantity| quantity.0.clone())
            .unwrap_or_else(|| panic!("{section}.{name} is missing"))
    }

    fn assert_managed_resources(resources: &ResourceRequirements, label: &str) {
        for (section, map) in [
            ("requests", resources.requests.as_ref()),
            ("limits", resources.limits.as_ref()),
        ] {
            let map = map.unwrap_or_else(|| panic!("{label} has no {section}"));
            let keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
            assert_eq!(
                keys,
                BTreeSet::from(["cpu", "ephemeral-storage", "memory"]),
                "{label} must set exactly the three managed resources in {section}"
            );
        }
        for name in ["cpu", "memory", "ephemeral-storage"] {
            let request = resource(resources, "requests", name);
            let limit = resource(resources, "limits", name);
            let request_value =
                crate::config::quantity_value(&request).expect("a valid request quantity");
            let limit_value =
                crate::config::quantity_value(&limit).expect("a valid limit quantity");
            assert!(
                request_value <= limit_value,
                "{label}: request {request} exceeds limit {limit} for {name}"
            );
        }
    }

    #[test]
    fn managed_containers_set_explicit_requests_and_limits_for_every_resource() {
        let config = Config::new("neha-workers", "token");
        let worker = worker_resource_requirements(&config);
        assert_eq!(resource(&worker, "requests", "cpu"), "250m");
        assert_eq!(resource(&worker, "limits", "cpu"), "2");
        assert_eq!(resource(&worker, "requests", "memory"), "512Mi");
        assert_eq!(resource(&worker, "limits", "memory"), "2Gi");
        assert_eq!(resource(&worker, "requests", "ephemeral-storage"), "1Gi");
        assert_eq!(resource(&worker, "limits", "ephemeral-storage"), "1Gi");
        assert_managed_resources(&worker, "worker");

        let cleanup = cleanup_resource_requirements();
        assert_eq!(resource(&cleanup, "requests", "cpu"), "50m");
        assert_eq!(resource(&cleanup, "requests", "memory"), "64Mi");
        assert_eq!(resource(&cleanup, "requests", "ephemeral-storage"), "128Mi");
        assert_eq!(resource(&cleanup, "limits", "cpu"), "200m");
        assert_eq!(resource(&cleanup, "limits", "memory"), "128Mi");
        assert_eq!(resource(&cleanup, "limits", "ephemeral-storage"), "128Mi");
        assert_managed_resources(&cleanup, "cleanup");

        let transfer = transfer_resource_requirements();
        assert_eq!(resource(&transfer, "requests", "cpu"), "100m");
        assert_eq!(resource(&transfer, "requests", "memory"), "128Mi");
        assert_eq!(
            resource(&transfer, "requests", "ephemeral-storage"),
            "128Mi"
        );
        assert_eq!(resource(&transfer, "limits", "cpu"), "1");
        assert_eq!(resource(&transfer, "limits", "memory"), "1Gi");
        assert_eq!(resource(&transfer, "limits", "ephemeral-storage"), "1Gi");
        assert_managed_resources(&transfer, "transfer");
    }

    #[test]
    fn worker_ephemeral_storage_request_follows_any_configured_limit() {
        for ephemeral in ["64Mi", "128Mi", "4Gi"] {
            let config =
                Config::new("neha-workers", "token").with_worker_ephemeral_storage_limit(ephemeral);
            let worker = worker_resource_requirements(&config);
            assert_eq!(
                resource(&worker, "requests", "ephemeral-storage"),
                ephemeral
            );
            assert_eq!(resource(&worker, "limits", "ephemeral-storage"), ephemeral);
            assert_managed_resources(&worker, "worker");
        }
    }

    #[tokio::test]
    async fn released_space_locks_are_not_retained() {
        let locks = SpaceLocks::default();
        for index in 0..64 {
            let key = format!("space-{index}");
            let guard = locks.lock(&key).await;
            drop(guard);
        }
        // Only the weak entry created and pruned by the last acquisition may
        // remain; the map never grows with the number of Spaces ever served.
        assert!(locks.len() <= 1, "released locks accumulated");
    }

    #[tokio::test]
    async fn the_same_space_lock_serializes_operations() {
        let locks = Arc::new(SpaceLocks::default());
        let first = locks.lock("space").await;
        let second = tokio::spawn({
            let locks = Arc::clone(&locks);
            async move {
                let _guard = locks.lock("space").await;
            }
        });
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(
            !second.is_finished(),
            "the same Space lock did not serialize"
        );
        drop(first);
        second.await.unwrap();
        assert!(locks.len() <= 1);
    }

    fn env_value<'a>(environment: &'a [EnvVar], name: &str) -> Option<&'a str> {
        environment
            .iter()
            .find(|variable| variable.name == name)
            .and_then(|variable| variable.value.as_deref())
    }

    fn env_names(environment: &[EnvVar]) -> BTreeSet<&str> {
        environment
            .iter()
            .map(|variable| variable.name.as_str())
            .collect()
    }

    const PROXY_ENV_NAMES: [&str; 6] = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "http_proxy",
        "https_proxy",
        "NO_PROXY",
        "no_proxy",
    ];

    #[test]
    fn worker_environment_omits_proxy_variables_by_default_and_for_blank_values() {
        let config = Config::new("neha-workers", "token");
        assert!(config.worker_egress_proxy.is_none());
        assert!(config.worker_no_proxy.is_empty());
        for proxy in [None, Some(""), Some("   ")] {
            let environment = worker_environment(
                "computer",
                "work.neha.test",
                "http://neha-gateway.neha-system.svc.cluster.local",
                None,
                proxy,
                &[],
            );
            let names = env_names(&environment);
            for name in PROXY_ENV_NAMES {
                assert!(!names.contains(name), "{name} was injected for {proxy:?}");
            }
        }
    }

    #[test]
    fn worker_environment_injects_the_egress_proxy_and_merged_no_proxy_list() {
        let proxy = "http://proxy.internal:3128/";
        let configured = vec![
            "corp.internal".to_owned(),
            "localhost".to_owned(),
            "gateway.internal:8443".to_owned(),
            "127.0.0.1".to_owned(),
        ];
        let environment = worker_environment(
            "computer",
            "work.neha.test",
            "http://neha-gateway.neha-system.svc.cluster.local",
            Some(30),
            Some(proxy),
            &configured,
        );
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            assert_eq!(env_value(&environment, name), Some(proxy), "{name}");
        }
        let expected = concat!(
            "localhost,127.0.0.1,::1,",
            "neha-gateway.neha-system.svc.cluster.local,",
            "corp.internal,gateway.internal:8443",
        );
        assert_eq!(env_value(&environment, "NO_PROXY"), Some(expected));
        assert_eq!(env_value(&environment, "no_proxy"), Some(expected));
        assert_eq!(
            env_names(&environment),
            BTreeSet::from([
                "NEHA_WORKER_SPACE_URL",
                "NEHA_SPACE_URL",
                "NEHA_WORKER_HOST",
                "NEHA_PUBLIC_HOST",
                "NEHA_WORKER_COMPUTER",
                "NEHA_WORKER_TOKEN",
                "NEHA_WORKER_WORKSPACE",
                WORKER_ORPHAN_DISCONNECT_ENV,
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "http_proxy",
                "https_proxy",
                "NO_PROXY",
                "no_proxy",
            ]),
            "only the Worker contract and proxy variables are injected"
        );
    }

    #[test]
    fn worker_no_proxy_strips_ipv6_brackets_and_deduplicates_configured_entries() {
        let environment = worker_environment(
            "computer",
            "work.neha.test",
            "http://[::1]:7337",
            None,
            Some("http://proxy.internal:3128"),
            &[
                "::1".to_owned(),
                "gateway.internal".to_owned(),
                "localhost".to_owned(),
            ],
        );
        assert_eq!(
            env_value(&environment, "NO_PROXY"),
            Some("localhost,127.0.0.1,::1,gateway.internal")
        );
        assert_eq!(
            env_value(&environment, "no_proxy"),
            env_value(&environment, "NO_PROXY")
        );
        assert_eq!(
            worker_no_proxy("https://[2001:db8::7]:8443", &[]),
            "localhost,127.0.0.1,::1,2001:db8::7"
        );
    }

    fn job_with_conditions(conditions: &[(&str, &str)]) -> Job {
        let conditions: Vec<_> = conditions
            .iter()
            .map(|(kind, status)| serde_json::json!({ "type": kind, "status": status }))
            .collect();
        serde_json::from_value(serde_json::json!({
            "apiVersion": "batch/v1",
            "kind": "Job",
            "metadata": { "name": "neha-restore-computer-g1" },
            "spec": {
                "template": {
                    "spec": {
                        "containers": [{ "name": "transfer", "image": "worker:test" }],
                        "restartPolicy": "Never",
                    },
                },
            },
            "status": { "conditions": conditions },
        }))
        .expect("a valid Job")
    }

    #[test]
    fn observed_restore_state_follows_the_restore_decision_table() {
        let running = job_with_conditions(&[]);
        let complete = job_with_conditions(&[("Complete", "True")]);
        let failed = job_with_conditions(&[("Failed", "True")]);

        // With a Job: a failed Job or Pod wins over a Complete condition.
        assert_eq!(
            observed_restore_state(None, Some(&failed), false, false),
            TransferState::Failed
        );
        assert_eq!(
            observed_restore_state(Some(TransferState::Complete), Some(&running), true, false),
            TransferState::Failed
        );
        assert_eq!(
            observed_restore_state(Some(TransferState::Running), Some(&complete), false, false),
            TransferState::Complete
        );
        assert_eq!(
            observed_restore_state(Some(TransferState::Complete), Some(&running), false, false),
            TransferState::Running
        );
        assert_eq!(
            observed_restore_state(None, Some(&running), false, true),
            TransferState::Running
        );

        // Without a Job: only a recorded Complete (or a legacy PVC with no
        // intent) is complete; a recorded Running was interrupted.
        assert_eq!(
            observed_restore_state(Some(TransferState::Complete), None, false, false),
            TransferState::Complete
        );
        assert_eq!(
            observed_restore_state(Some(TransferState::Failed), None, false, false),
            TransferState::Failed
        );
        assert_eq!(
            observed_restore_state(Some(TransferState::Running), None, false, false),
            TransferState::Failed
        );
        assert_eq!(
            observed_restore_state(None, None, false, true),
            TransferState::Failed
        );
        assert_eq!(
            observed_restore_state(None, None, false, false),
            TransferState::Complete
        );
    }
}
