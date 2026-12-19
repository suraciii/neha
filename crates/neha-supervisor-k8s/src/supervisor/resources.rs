//! Kubernetes resource queries, conditional deletion, and release waits.
//!
//! Queries merge authoritative label lists with the reflector cache, and
//! deletes carry the observed uid and resourceVersion so a replaced object is
//! never removed by mistake.

use std::collections::BTreeMap;
use std::time::Duration;

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{PersistentVolumeClaim, Pod, Secret};
use kube::api::ListParams;
use kube::{Resource, ResourceExt};

use crate::error::Error;
use crate::transfer::{self, ARCHIVE_JOB_PREFIX, RESTORE_JOB_PREFIX};

use super::api::{backend_error, delete_observed_retry, ensure_same_uid};
use super::naming::{computer_selector, pod_name, pvc_name, space_selector};
use super::observed::{
    job_uses_pvc, managed_role, pod_is_terminal, pod_occupies_pvc, pod_owned_by, pod_uses_pvc,
    validate_pod_owner, validate_secret_owner, validate_secret_role, validate_worker_metadata,
};
use super::{COMPUTER_LABEL, ManagedRole, REQUEST_BUDGET, Supervisor};

impl Supervisor {
    pub(super) async fn all_pods_using_pvc(&self, computer: &str) -> Result<Vec<Pod>, Error> {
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

    pub(super) async fn occupying_pods(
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
    pub(super) async fn delete_terminal_owned_job(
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
    pub(super) async fn transfer_pod(
        &self,
        job: &Job,
        computer: &str,
    ) -> Result<Option<Pod>, Error> {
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

    pub(super) async fn jobs_using_pvc(&self, computer: &str) -> Result<Vec<Job>, Error> {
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

    pub(super) async fn worker_job_candidates(&self, computer: &str) -> Result<Vec<Job>, Error> {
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
    pub(super) async fn resolve_cached_pods(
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

    pub(super) async fn resolve_cached_jobs(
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

    pub(super) async fn space_pods(&self, space_id: &str) -> Result<Vec<Pod>, Error> {
        Ok(self
            .pods
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    pub(super) async fn space_secrets(&self, space_id: &str) -> Result<Vec<Secret>, Error> {
        Ok(self
            .secrets
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    pub(super) async fn space_jobs(&self, space_id: &str) -> Result<Vec<Job>, Error> {
        Ok(self
            .jobs
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    pub(super) async fn space_pvcs(
        &self,
        space_id: &str,
    ) -> Result<Vec<PersistentVolumeClaim>, Error> {
        Ok(self
            .pvcs
            .list(&ListParams::default().labels(&space_selector(space_id)))
            .await
            .map_err(backend_error)?
            .items)
    }

    pub(super) async fn delete_pod_and_wait(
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

    pub(super) async fn wait_for_jobs_gone(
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

    pub(super) async fn wait_for_pods_gone(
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
}
