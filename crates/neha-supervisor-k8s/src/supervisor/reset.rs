//! One-shot reset Jobs and durable reset state on Worker PVCs.
//!
//! A reset records its generation on the PVC, creates the cleanup Job once, and
//! reconciles the Job condition back into the PVC reset state.

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use kube::api::{Patch, PatchParams, PostParams};
use kube::{Resource, ResourceExt};
use neha::cluster::{ResetState, ResetStatusResponse};
use serde_json::json;

use crate::error::Error;
use crate::transfer::TransferState;

use super::api::{
    backend_error, ensure_same_uid, epoch_did_not_converge, is_conflict, is_not_found,
    resource_version,
};
use super::naming::{pod_name, pvc_name, reset_job_name};
use super::observed::{
    active_job_conflict, is_owned_worker_job, job_is_active, job_is_complete, job_is_failed,
    job_uses_pvc, managed_role, pvc_has_transfer_label, pvc_reset_generation, pvc_reset_state,
    pvc_space, terminal_job_uids, validate_pvc_owner, validate_worker_metadata,
};
use super::{
    EPOCH_ATTEMPTS, ManagedRole, REQUEST_BUDGET, RESET_GENERATION_ANNOTATION,
    RESET_GENERATION_LABEL, RESET_INTENT_ANNOTATION, RESET_STATE_ANNOTATION, Supervisor,
};

impl Supervisor {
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

    pub(super) async fn current_reset_job(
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

    pub(super) async fn reconcile_reset_state(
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

    pub(super) async fn persist_reset_before_freeze(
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
}
