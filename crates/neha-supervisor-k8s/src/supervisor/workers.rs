//! Worker lifecycle operations.
//!
//! Create, start, stop, delete one Worker, and delete every Worker of a Space.
//! Each operation runs against one observed Worker and leaves its PVC unless the
//! caller explicitly deletes it.

use std::collections::BTreeSet;
use std::time::Duration;

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{PersistentVolumeClaim, Pod, Secret};
use kube::api::{ListParams, PostParams};
use kube::{Resource, ResourceExt};
use neha::cluster::admission::{AdmitDecision, WorkerKey};
use neha::cluster::{
    CapacityPressure, CreateWorkerRequest, CreateWorkerResponse, ResetState, StartPriority,
    StartWorkerRequest,
};

use crate::error::Error;
use crate::transfer::{self, TransferState};

use super::api::{backend_error, delete_observed_retry, ensure_same_uid, is_conflict};
use super::capacity::{InFlightGuard, StartWorkerOutcome, queued_since_instant};
use super::hold::HOLD_WAIT_BUDGET;
use super::naming::{
    computer_from_name, computer_selector, config_map_name, pod_name, pvc_name, reset_job_name,
    secret_name, space_selector,
};
use super::observed::{
    active_job_conflict, config_map_epoch, ensure_epoch_not_regressed, is_owned_worker_job,
    job_is_active, job_is_complete, job_is_failed, log_pod_takeover, managed_role, pod_is_terminal,
    pod_is_unschedulable, pod_owned_by_any, pod_takeoverable, pod_uses_pvc, pvc_epoch,
    pvc_has_transfer_label, pvc_reset_generation, pvc_space, terminal_job_uids,
    validate_managed_job_identity, validate_optional_owner, validate_pod_owner, validate_pvc_owner,
    validate_secret_owner, validate_secret_role, validate_space_config_map,
    validate_worker_metadata, worker_computer, worker_releases_hold, worker_space,
};
use super::{
    IMAGE_ANNOTATION, ManagedRole, PUBLIC_HOST_ANNOTATION, PURGED_DATA_KEY,
    START_INTENT_ANNOTATION, Supervisor,
};

impl Supervisor {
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
        let image = request.image.as_deref().map(str::trim);
        self.check_worker_image(image)?;
        let image = image.unwrap_or(self.config.worker_image());
        let _guard = self.lock_space(request.space_id.as_deref()).await;
        let computer = request.computer.as_str();
        let space_id = request.space_id.as_deref();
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
    ) -> Result<StartWorkerOutcome, Error> {
        self.start_worker_with(computer, space_id, epoch, None)
            .await
    }

    /// Starts a Worker with an optional queue-capable client request.
    ///
    /// A `request` body lets a full active limit or an unschedulable existing
    /// Pod answer `Queued` instead of the legacy adopt-only path.
    pub async fn start_worker_with(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        request: Option<&StartWorkerRequest>,
    ) -> Result<StartWorkerOutcome, Error> {
        self.run_live(Box::pin(
            self.start_worker_live(computer, space_id, epoch, request),
        ))
        .await
    }

    async fn start_worker_live(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        request: Option<&StartWorkerRequest>,
    ) -> Result<StartWorkerOutcome, Error> {
        let request_started = tokio::time::Instant::now();
        self.assert_live()?;
        self.wait_cache_before_mutation().await?;
        let _guard = self.lock_space(space_id).await;
        self.reject_purged_worker(computer, space_id).await?;
        let pvc = self.prepare_worker(computer, space_id, epoch).await?;
        let image_annotation = pvc
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(IMAGE_ANNOTATION))
            .cloned();
        self.check_worker_image(image_annotation.as_deref())?;
        let image = image_annotation.unwrap_or_else(|| self.config.worker_image().to_owned());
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
        let public_host = pvc
            .metadata
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.get(PUBLIC_HOST_ANNOTATION))
            .cloned()
            .or_else(|| self.config.public_host().map(str::to_owned));

        let key = WorkerKey::new(actual_space.as_deref(), computer);
        let mut replace_pod = None;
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
                    self.mark_worker_active(actual_space.as_deref(), computer);
                    if pod_is_unschedulable(&pod) && request.is_some() {
                        return Ok(StartWorkerOutcome::Queued {
                            retry_after: Duration::from_secs(3),
                            reason: "cluster_capacity".to_owned(),
                            pressure: CapacityPressure::Full,
                        });
                    }
                    log_pod_takeover(&pod, computer, &image);
                    if self.config.local_storage_hold()
                        && worker_releases_hold(&pod, computer, actual_space.as_deref())
                    {
                        self.release_hold(computer, actual_space.as_deref(), epoch, &pvc)
                            .await?;
                    }
                    return Ok(StartWorkerOutcome::Started);
                }
                replace_pod = Some(pod);
            }
            None => {}
        }

        let already_active = replace_pod
            .as_ref()
            .is_some_and(|pod| !pod_is_terminal(pod));
        let priority = request.map_or(StartPriority::Interactive, |request| request.priority);
        let fair_key = request.and_then(|request| request.fair_key.as_deref());
        let queued_since =
            request.and_then(|request| queued_since_instant(request.queued_since_ms));
        match self.try_start_admission(
            key.clone(),
            already_active,
            priority,
            fair_key,
            queued_since,
        )? {
            AdmitDecision::Allow => {}
            AdmitDecision::Queued {
                retry_after,
                pressure,
            } => {
                return Ok(StartWorkerOutcome::Queued {
                    retry_after,
                    reason: "capacity_limit".to_owned(),
                    pressure,
                });
            }
            AdmitDecision::QueueFull { .. } => return Err(Error::CapacityExhausted),
        }
        let _in_flight = InFlightGuard::new(self, key.clone());
        if let Some(pod) = replace_pod {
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
        let started = match self.pods.create(&PostParams::default(), &pod).await {
            Ok(created) => {
                // The watch has not delivered this Pod yet: count it from the
                // pending record before the in-flight slot is released so a
                // queued Worker cannot be promoted from a view that misses it.
                self.record_pending_active(key.clone());
                self.clear_pvc_intent(computer, &pvc, START_INTENT_ANNOTATION)
                    .await?;
                created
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
                    self.record_pending_active(key.clone());
                    if pod_is_unschedulable(&existing) && request.is_some() {
                        self.clear_pvc_intent(computer, &pvc, START_INTENT_ANNOTATION)
                            .await?;
                        return Ok(StartWorkerOutcome::Queued {
                            retry_after: Duration::from_secs(3),
                            reason: "cluster_capacity".to_owned(),
                            pressure: CapacityPressure::Full,
                        });
                    }
                    log_pod_takeover(&existing, computer, &image);
                    self.clear_pvc_intent(computer, &pvc, START_INTENT_ANNOTATION)
                        .await?;
                    existing
                } else {
                    return Err(Error::Conflict(
                        "the Worker Pod changed during startup".to_owned(),
                    ));
                }
            }
            Err(error) => return Err(backend_error(error)),
        };
        if self.config.local_storage_hold()
            && worker_releases_hold(&started, computer, actual_space.as_deref())
        {
            self.release_hold(computer, actual_space.as_deref(), epoch, &pvc)
                .await?;
        }
        Ok(StartWorkerOutcome::Started)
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
                        self.release_worker_capacity(Some(space_id), computer);
                        return Ok(());
                    }
                    self.reject_purged_worker(computer, Some(space_id)).await?;
                    self.check_space_epoch_if_present(space_id, epoch).await?;
                }
                self.release_worker_capacity(space_id, computer);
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
            if self.config.local_storage_hold()
                && let Some(node) = pod
                    .spec
                    .as_ref()
                    .and_then(|spec| spec.node_name.as_deref())
                    .filter(|node| !node.is_empty())
            {
                self.ensure_hold_before_stop(computer, actual_space.as_deref(), epoch, &pvc, node)
                    .await?;
            }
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
        self.release_worker_capacity(actual_space.as_deref(), computer);
        Ok(())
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
                self.release_worker_capacity(Some(space_id), computer);
                return Ok(());
            }
            self.release_worker_capacity(space_id, computer);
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
        if let Some(pvc) = &pvc {
            self.release_hold(computer, actual_space.as_deref(), epoch, pvc)
                .await?;
        }
        self.release_worker_capacity(actual_space.as_deref(), computer);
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
        let mut computers = BTreeSet::new();
        for pvc in &original_pvcs {
            computers.insert(computer_from_name(pvc.name_any().as_str())?);
        }
        for pod in &pods {
            computers.insert(worker_computer(pod.meta())?);
        }
        for secret in &secrets {
            computers.insert(worker_computer(secret.meta())?);
        }
        for job in &jobs {
            computers.insert(worker_computer(job.meta())?);
        }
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

        if keep_data && self.config.local_storage_hold() {
            let mut pending_holds = Vec::new();
            for pvc in &pvcs {
                let computer = computer_from_name(pvc.name_any().as_str())?;
                if let Some(node) = pods
                    .iter()
                    .find(|pod| pod.name_any() == pod_name(&computer))
                    .and_then(|pod| pod.spec.as_ref())
                    .and_then(|spec| spec.node_name.as_deref())
                    .filter(|node| !node.is_empty())
                    && let Some(pending) = self
                        .ensure_hold_created(&computer, Some(space_id), epoch, pvc, node)
                        .await?
                {
                    pending_holds.push(pending);
                }
            }
            if !pending_holds.is_empty() {
                let deadline = tokio::time::Instant::now() + HOLD_WAIT_BUDGET;
                self.wait_for_holds_scheduled(pending_holds, deadline)
                    .await?;
            }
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
                let expected_computer = computer.clone();
                let supervisor = self.clone();
                delete_observed_retry(
                    &self.pvcs,
                    pvc,
                    self,
                    move |current: &PersistentVolumeClaim| {
                        let current = current.clone();
                        let supervisor = supervisor.clone();
                        let computer = expected_computer.clone();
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
                self.release_hold(&computer, Some(space_id), epoch, pvc)
                    .await?;
            }
        }
        let computers: Vec<String> = computers.into_iter().collect();
        self.release_space_capacity(space_id, &computers);
        Ok(())
    }
}
