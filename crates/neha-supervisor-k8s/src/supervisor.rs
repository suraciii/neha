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

use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{
    Capabilities, ConfigMap, Container, EmptyDirVolumeSource, EnvVar, EnvVarSource,
    PersistentVolumeClaim, PersistentVolumeClaimSpec, PersistentVolumeClaimVolumeSource, Pod,
    PodSecurityContext, PodSpec, PodTemplateSpec, ResourceRequirements, SeccompProfile, Secret,
    SecretKeySelector, SecurityContext, Volume, VolumeMount, VolumeResourceRequirements,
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
            self.delete_terminal_reset_job(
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
        if reset_jobs.iter().any(|job| {
            !is_owned_worker_job(job, computer, actual_space.as_deref()) || job_is_active(job)
        }) {
            return Err(Error::Conflict(
                "a reset Job still occupies this Worker".to_owned(),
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
        if reset_jobs.iter().any(job_is_active) {
            return Err(Error::Conflict(
                "a reset Job still occupies this Worker".to_owned(),
            ));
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
            self.delete_terminal_reset_job(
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
        if reset_jobs.iter().any(|job| {
            !is_owned_worker_job(job, computer, actual_space.as_deref()) || job_is_active(job)
        }) {
            return Err(Error::Conflict(
                "a reset Job still occupies this Worker".to_owned(),
            ));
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
        let secret = self
            .secrets
            .get_opt(&secret_name(computer))
            .await
            .map_err(backend_error)?;
        let jobs = self.worker_job_candidates(computer).await?;
        let mut job_uids = Vec::with_capacity(jobs.len());
        for job in &jobs {
            worker_space(job.meta(), computer)?;
            job_uids.push(
                job.meta()
                    .uid
                    .clone()
                    .ok_or_else(|| Error::Internal("a reset Job has no uid".to_owned()))?,
            );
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
        if observed_pvc.is_none() && pods.is_empty() && secret.is_none() && jobs.is_empty() {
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
        if let Some(secret) = &secret {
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
        if let Some(secret) = &secret {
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
        for annotation in [START_INTENT_ANNOTATION, RESET_INTENT_ANNOTATION] {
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
            let value = if annotation == RESET_INTENT_ANNOTATION {
                let generation = generation.ok_or_else(|| {
                    Error::Internal("a reset intent needs a generation".to_owned())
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
        if pvc_reset_generation(&current)? != pvc_reset_generation(pvc)? {
            return Err(Error::Conflict(
                "the reset generation changed during the operation".to_owned(),
            ));
        }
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
        if annotation == RESET_INTENT_ANNOTATION
            && generation != Some(pvc_reset_generation(&current)?)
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
        self.resolve_pvc_intent(
            computer,
            space_id,
            &pvc,
            RESET_INTENT_ANNOTATION,
            job_committed,
        )
        .await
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
                    "the reset generation changed during the operation".to_owned(),
                ));
            }
            let annotations = current.metadata.annotations.clone().unwrap_or_default();
            let mut effective_annotation = annotation;
            if let (Some((key, None)), Some(expected_value)) = (annotation, expected_value)
                && annotations.get(key).map(String::as_str) != Some(expected_value)
            {
                // A newer intent (or no intent) is present: keep it and only
                // synchronize the label with the annotations that exist now.
                effective_annotation = None;
            }
            let mut start_present = annotations.contains_key(START_INTENT_ANNOTATION);
            let mut reset_present = annotations.contains_key(RESET_INTENT_ANNOTATION);
            if let Some((key, value)) = effective_annotation {
                if key == START_INTENT_ANNOTATION {
                    start_present = value.is_some();
                } else {
                    reset_present = value.is_some();
                }
            }
            let desired_label = (start_present || reset_present).then_some("1");
            let current_label = current
                .metadata
                .labels
                .as_ref()
                .and_then(|labels| labels.get(INTENT_LABEL))
                .map(String::as_str);
            let annotation_matches = effective_annotation
                .is_none_or(|(key, value)| annotations.get(key).map(String::as_str) == value);
            if annotation_matches && current_label == desired_label {
                self.assert_live()?;
                return Ok(current);
            }
            let resource_version = resource_version(current.meta())?;
            let mut metadata = json!({
                "name": pvc_name(computer),
                "namespace": self.config.namespace(),
                "resourceVersion": resource_version,
                "labels": { INTENT_LABEL: desired_label },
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

    async fn delete_terminal_reset_job(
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
        let prefix = format!("neha-clean-{computer}-");
        let claim = pvc_name(computer);
        let labeled = self
            .jobs
            .list(&ListParams::default().labels(&computer_selector(computer)))
            .await
            .map_err(backend_error)?
            .items;
        let mut cached = self.cache.jobs_using_claim(&claim);
        cached.extend(self.cache.jobs_with_prefix(&prefix));
        Ok(self
            .resolve_cached_jobs(labeled, cached)
            .await?
            .into_iter()
            .filter(|job| {
                job_uses_pvc(job, &claim)
                    || job.name_any().starts_with(&prefix)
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

    fn secret_object(&self, computer: &str, space_id: Option<&str>, token: &str) -> Secret {
        Secret {
            metadata: ObjectMeta {
                name: Some(secret_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_labels(computer, space_id)),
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
                labels: Some(worker_labels(computer, space_id)),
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

fn worker_environment(
    computer: &str,
    public_host: &str,
    space_url: &str,
    orphan_disconnect_seconds: Option<u64>,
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
    environment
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

fn reset_job_labels(
    computer: &str,
    space_id: Option<&str>,
    generation: u64,
) -> BTreeMap<String, String> {
    let mut labels = worker_labels(computer, space_id);
    labels.insert(RESET_GENERATION_LABEL.to_owned(), generation.to_string());
    labels
}

fn reset_job_name(computer: &str, generation: u64) -> String {
    format!("neha-clean-{computer}-g{generation}")
}

fn space_selector(space_id: &str) -> String {
    format!("{WORKER_LABEL}=1,{SPACE_LABEL}={space_id}")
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
    worker_space(job.meta(), computer).is_ok_and(|space| space.as_deref() == space_id)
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
            annotations.contains_key(START_INTENT_ANNOTATION)
                || annotations.contains_key(RESET_INTENT_ANNOTATION)
        })
}

fn parse_intent(annotation: &str, value: &str) -> Result<(i64, Option<u64>), Error> {
    if annotation == RESET_INTENT_ANNOTATION {
        if let Some((timestamp, generation)) = value.split_once(':') {
            let timestamp = timestamp
                .parse::<i64>()
                .map_err(|_| Error::Internal("a Worker reset intent is invalid".to_owned()))?;
            let generation = generation
                .parse::<u64>()
                .map_err(|_| Error::Internal("a Worker reset intent is invalid".to_owned()))?;
            Ok((timestamp, Some(generation)))
        } else {
            value
                .parse::<i64>()
                .map(|timestamp| (timestamp, None))
                .map_err(|_| Error::Internal("a Worker reset intent is invalid".to_owned()))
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
        .cloned()
}

fn resource_space(metadata: &ObjectMeta) -> Option<String> {
    metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(SPACE_LABEL))
        .cloned()
}

fn reconciled_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = worker_computer(metadata)?;
    let parsed = uuid::Uuid::parse_str(&computer)
        .map_err(|_| Error::Conflict("Worker Computer label is invalid".to_owned()))?;
    if parsed.to_string() != computer {
        return Err(Error::Conflict(
            "Worker Computer label is not canonical".to_owned(),
        ));
    }
    validate_worker_metadata(metadata, &computer, Some(space_id))?;
    Ok(computer)
}

fn reconciled_intent_pvc_computer(metadata: &ObjectMeta) -> Result<String, Error> {
    let computer = worker_computer(metadata)?;
    let parsed = uuid::Uuid::parse_str(&computer)
        .map_err(|_| Error::Conflict("Worker Computer label is invalid".to_owned()))?;
    if parsed.to_string() != computer {
        return Err(Error::Conflict(
            "Worker Computer label is not canonical".to_owned(),
        ));
    }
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
    if metadata.name.as_deref() != Some(secret_name(&computer).as_str()) {
        return Err(Error::Conflict("Secret name is not canonical".to_owned()));
    }
    Ok(computer)
}

fn reconciled_pod_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    if metadata.name.as_deref() != Some(pod_name(&computer).as_str()) {
        return Err(Error::Conflict("Pod name is not canonical".to_owned()));
    }
    Ok(computer)
}

fn reconciled_job_computer(metadata: &ObjectMeta, space_id: &str) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    validate_reconciled_job_name(metadata, &computer)?;
    Ok(computer)
}

fn validate_reconciled_job_name(metadata: &ObjectMeta, computer: &str) -> Result<(), Error> {
    let prefix = format!("neha-clean-{computer}-g");
    let generation = metadata
        .name
        .as_deref()
        .and_then(|name| name.strip_prefix(&prefix))
        .filter(|generation| !generation.is_empty())
        .and_then(|generation| generation.parse::<u64>().ok())
        .ok_or_else(|| Error::Conflict("Job name is not canonical".to_owned()))?;
    if metadata.name.as_deref() != Some(reset_job_name(computer, generation).as_str()) {
        return Err(Error::Conflict("Job name is not canonical".to_owned()));
    }
    if metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(RESET_GENERATION_LABEL))
        .map(String::as_str)
        != Some(generation.to_string().as_str())
    {
        return Err(Error::Conflict(
            "Job generation label is not canonical".to_owned(),
        ));
    }
    Ok(())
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
    Ok(labels.get(SPACE_LABEL).cloned())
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
}
