//! Worker archive and restore Jobs, PVC transfer generations, and intents.
//!
//! Archive and restore are asynchronous: the PVC records the accepted
//! generation and in-flight intent, while this module creates the credential
//! Secret, Job, and restore PVC and reports each observable transfer state.

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{PersistentVolumeClaim, Secret};
use kube::api::{DeleteParams, ListParams, Patch, PatchParams, PostParams, Preconditions};
use kube::{Resource, ResourceExt};
use neha::cluster::ResetState;
use serde_json::{Value, json};

use crate::error::Error;
use crate::transfer::{
    self, ARCHIVE_INTENT_ANNOTATION, ArchiveRequest, ArchiveStatusResponse,
    RESTORE_INTENT_ANNOTATION, RESTORE_STATE_ANNOTATION, RestoreRequest, RestoreStatusResponse,
    TRANSFER_LABEL, TransferKind, TransferState,
};

use super::api::{
    backend_error, delete_observed_retry, ensure_same_uid, epoch_did_not_converge, is_conflict,
    is_not_found, resource_version,
};
use super::naming::{computer_selector, pod_name, pvc_name, secret_name, transfer_selector};
use super::observed::{
    active_job_conflict, ensure_epoch_not_regressed, ensure_pvc_generations_unchanged,
    is_owned_worker_job, job_is_active, job_is_complete, job_is_failed, job_uses_pvc, managed_role,
    observed_restore_state, parse_intent, pvc_epoch, pvc_has_intent, pvc_has_transfer_label,
    pvc_restore_state, pvc_space, pvc_transfer_generation, terminal_job_uids, validate_pod_owner,
    validate_pvc_owner, validate_secret_owner, validate_worker_metadata,
};
use super::{EPOCH_ATTEMPTS, ManagedRole, REQUEST_BUDGET, Supervisor};

// A missing Job is normally repairable. A delayed POST must not recreate one
// after a wake has cancelled it. Only the latest cancellation matters.
const CANCELLED_ARCHIVE: &str = "neha.cancelled-archive-generation";

/// Whether the PVC's cancellation fence names this archive generation.
pub(super) fn archive_cancelled(pvc: &PersistentVolumeClaim, generation: u64) -> bool {
    pvc.annotations()
        .get(CANCELLED_ARCHIVE)
        .is_some_and(|value| value == &generation.to_string())
}

impl Supervisor {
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
        let mut secret = self.transfer_secret_object(
            computer,
            actual_space.as_deref(),
            generation,
            &request.url,
            &headers,
        );
        if let Some(parts) = &request.multipart {
            let manifest =
                neha::cluster::transfer::encode_archive_parts(parts).map_err(Error::BadRequest)?;
            secret
                .data
                .get_or_insert_default()
                .insert("parts.json".into(), k8s_openapi::ByteString(manifest));
        }
        let mut repair = false;
        if recorded > 0 && generation == recorded {
            if pvc.annotations().get(CANCELLED_ARCHIVE) == Some(&generation.to_string()) {
                return Err(Error::Conflict(
                    "this archive generation was cancelled".into(),
                ));
            }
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
        // semantics. With binary injection the Job uses the trusted Worker
        // binary image instead.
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

    /// Stop an uncommitted upload, never the PVC holding its source data.
    pub async fn cancel_archive_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        generation: u64,
    ) -> Result<(), Error> {
        self.run_live(Box::pin(async {
            let started = tokio::time::Instant::now();
            self.assert_live()?;
            let _guard = self.lock_space(space_id).await;
            self.reject_purged_worker(computer, space_id).await?;
            let pvc = self.prepare_worker(computer, space_id, epoch).await?;
            let owner = pvc_space(&pvc);
            let space_id = owner.as_deref();
            if generation == 0
                || pvc_transfer_generation(&pvc, TransferKind::Archive)? != generation
            {
                return Err(Error::Conflict("the archive generation changed".into()));
            }
            let job = self
                .current_transfer_job(computer, space_id, &pvc, TransferKind::Archive)
                .await?;
            if job.as_ref().is_some_and(job_is_complete) {
                return Err(Error::Conflict("the archive Job completed".into()));
            }
            let had_job = job.is_some();
            // Fence repairs before removing the Job, including across a restart.
            self.fence_cancelled_archive(computer, space_id, epoch, generation, &pvc)
                .await?;
            if let Some(mut current) = job {
                let name = current.name_any();
                let mut deleted = false;
                for attempt in 0..EPOCH_ATTEMPTS {
                    if attempt > 0 {
                        let Some(fresh) = self.jobs.get_opt(&name).await.map_err(backend_error)?
                        else {
                            deleted = true;
                            break;
                        };
                        ensure_same_uid(&fresh, &current)?;
                        if job_is_complete(&fresh) {
                            return Err(Error::Conflict("the archive Job completed".into()));
                        }
                        current = fresh;
                    }
                    // Preconditions keep a racing completion from being deleted
                    // blindly; a conflict re-checks UID and completion first.
                    let params =
                        DeleteParams {
                            preconditions: Some(Preconditions {
                                uid: Some(current.uid().ok_or_else(|| {
                                    Error::Internal("archive Job has no uid".into())
                                })?),
                                resource_version: Some(resource_version(current.meta())?),
                            }),
                            ..DeleteParams::foreground()
                        };
                    self.verify_worker_epoch(computer, space_id, epoch, &pvc)
                        .await?;
                    self.assert_live()?;
                    match self.jobs.delete(&name, &params).await {
                        Ok(_) => {
                            self.wait_for_jobs_gone(&[current], started).await?;
                            deleted = true;
                            break;
                        }
                        Err(error) if is_not_found(&error) => {
                            deleted = true;
                            break;
                        }
                        Err(error) if is_conflict(&error) => continue,
                        Err(error) => return Err(backend_error(error)),
                    }
                }
                if !deleted {
                    return Err(Error::Conflict("the archive Job changed".into()));
                }
            }
            self.verify_worker_epoch(computer, space_id, epoch, &pvc)
                .await?;
            self.reconcile_delete_transfer_secret(computer, space_id, generation)
                .await?;
            if pvc_has_intent(&pvc, TransferKind::Archive) {
                if had_job {
                    self.clear_pvc_intent(computer, &pvc, ARCHIVE_INTENT_ANNOTATION)
                        .await?;
                } else {
                    // Without a Job the create may still be in flight, so only
                    // an expired intent (or one for another generation) may
                    // be cleared here.
                    self.resolve_transfer_intent(
                        computer,
                        space_id,
                        &pvc,
                        TransferKind::Archive,
                        false,
                    )
                    .await?;
                }
            }
            self.clear_transfer_label_when_idle(computer, space_id)
                .await
        }))
        .await
    }

    /// Records the cancelled archive generation with a resourceVersion CAS.
    ///
    /// A concurrent PVC write fails closed and retries from a fresh read that
    /// re-validates the owner, UID, epoch, and recorded archive generation.
    async fn fence_cancelled_archive(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        generation: u64,
        expected: &PersistentVolumeClaim,
    ) -> Result<(), Error> {
        if archive_cancelled(expected, generation) {
            return Ok(());
        }
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
                if is_not_found(&error) {
                    Error::Conflict("the Worker PVC disappeared".to_owned())
                } else {
                    backend_error(error)
                }
            })?;
            validate_pvc_owner(&current, computer, space_id)?;
            ensure_same_uid(&current, expected)?;
            ensure_epoch_not_regressed(pvc_epoch(&current)?, epoch)?;
            if pvc_transfer_generation(&current, TransferKind::Archive)? != generation {
                return Err(Error::Conflict("the archive generation changed".into()));
            }
            if archive_cancelled(&current, generation) {
                return Ok(());
            }
            let resource_version = resource_version(current.meta())?;
            let patch = json!({ "metadata": {
                "resourceVersion": resource_version,
                "annotations": { CANCELLED_ARCHIVE: generation.to_string() },
            }});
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
                Ok(_) => return Ok(()),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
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
                parts: None,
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
        let (state, metadata, terminal) = match job {
            None => (
                TransferState::Failed,
                None,
                !pvc_has_intent(&pvc, TransferKind::Archive),
            ),
            Some(job) if job_is_failed(&job) => (TransferState::Failed, None, true),
            Some(job) if !job_is_complete(&job) => (TransferState::Running, None, false),
            Some(job) => {
                let metadata = match self.transfer_pod(&job, computer).await? {
                    Some(pod) => transfer::archive_pod_metadata(&pod),
                    None => None,
                };
                match metadata {
                    Some(metadata) => (TransferState::Complete, Some(metadata), true),
                    None => (TransferState::Failed, None, true),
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
            parts: metadata.as_ref().and_then(|metadata| metadata.parts),
            bytes: metadata.as_ref().map(|metadata| metadata.bytes),
            sha256: metadata.map(|metadata| metadata.sha256),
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
        self.check_worker_image(request.image.as_deref())?;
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

    /// Observes one Worker's restore state and persists a changed value.
    ///
    /// Only live write paths call this, so the read-only restore status
    /// endpoint never patches the PVC. A Worker with no recorded restore
    /// generation is complete. The caller receives the reconciled state
    /// together with the latest PVC.
    pub(super) async fn reconcile_restore_state(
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
    pub(super) async fn clear_transfer_label_when_idle(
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
    pub(super) async fn clear_transfer_label_snapshot(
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
    pub(super) async fn resolve_transfer_intent(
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
}
