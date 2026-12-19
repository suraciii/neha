//! Periodic reconciliation of legacy resources, intents, purges, and transfers.
//!
//! Reconciliation is idempotent and driven from observed Kubernetes state: it
//! clears expired intents, finishes pending Space purges, removes stale transfer
//! resources, and validates every labeled managed object.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{ConfigMap, PersistentVolumeClaim, Pod, Secret};
use kube::Resource;
use kube::api::{
    Api, DeleteParams, ListParams, Patch, PatchParams, Preconditions, PropagationPolicy,
    ResourceExt,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::error::Error;
use crate::transfer::{self, TransferKind};

use super::api::{
    backend_error, delete_observed_retry, epoch_did_not_converge, is_conflict, is_not_found,
    resource_version,
};
use super::naming::{
    computer_from_name, config_map_name, intent_selector, purge_pending_selector, space_selector,
    transfer_pvc_selector, transfer_selector,
};
use super::observed::{
    canonical_worker, has_pvc_intent, job_is_complete, job_is_failed, label_value, parse_intent,
    pod_owned_by, pvc_has_intent, pvc_space, pvc_transfer_generation,
    reconciled_intent_pvc_computer, reconciled_job_computer, reconciled_pod_computer,
    reconciled_pvc_computer, reconciled_secret_computer, resource_space, transfer_job_identity,
    transfer_pod_identity, transfer_secret_identity, transfer_secret_within_creation_grace,
    validate_pvc_owner, validate_reconciled_job, validate_reconciled_pod, validate_reconciled_pvc,
    validate_reconciled_secret, validate_space_config_map,
};
use super::{
    COMPUTER_LABEL, EPOCH_ATTEMPTS, INTENT_ANNOTATIONS, INTENT_LABEL, PURGE_PENDING_LABEL,
    PURGE_QUIESCENCE_SECONDS, PURGED_AT_DATA_KEY, PURGED_CLEANED_DATA_KEY, PURGED_DATA_KEY,
    SPACE_LABEL, Supervisor, WORKER_LABEL,
};

impl Supervisor {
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

    pub(super) async fn reconcile_delete_transfer_secret(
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
}
