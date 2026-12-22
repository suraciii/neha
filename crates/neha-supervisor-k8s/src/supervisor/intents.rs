//! Durable PVC write intents.
//!
//! Every Worker mutation records a timestamped, generation-scoped annotation on
//! the PVC before its POST. These helpers set, clear, patch, and resolve those
//! intents after a crash or on reconciliation.

use std::time::Duration;

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{PersistentVolumeClaim, Pod};
use kube::Resource;
use kube::api::{Patch, PatchParams};
use serde_json::json;

use crate::config::{APISERVER_REQUEST_TIMEOUT_SECS, INTENT_WINDOW_MARGIN_SECS};
use crate::error::Error;
use crate::transfer::{
    ARCHIVE_INTENT_ANNOTATION, RESTORE_INTENT_ANNOTATION, TRANSFER_LABEL, TransferKind,
};

use super::api::{
    backend_error, ensure_same_uid, epoch_did_not_converge, is_conflict, resource_version,
};
use super::naming::pvc_name;
use super::observed::{
    committed_reset_job, committed_worker_pod, ensure_pvc_generations_unchanged,
    intent_is_generation_scoped, parse_intent, pvc_has_transfer_label, pvc_intent_generation,
    pvc_reset_generation, pvc_space, validate_pvc_owner,
};
use super::{
    EPOCH_ATTEMPTS, INTENT_ANNOTATIONS, INTENT_LABEL, RESET_INTENT_ANNOTATION,
    START_INTENT_ANNOTATION, Supervisor,
};

impl Supervisor {
    pub(super) async fn set_pvc_intent(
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

    pub(super) async fn clear_pvc_intent(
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

    pub(super) async fn resolve_pvc_intents(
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
    pub(super) async fn resolve_pvc_intents_with(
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

    /// Writes one intent annotation and keeps `neha.has-intent=1` in step.
    ///
    /// Without an annotation change this synchronizes the label with the
    /// annotations that are already present, repairing a label that drifted
    /// from the recorded intents. Setting any intent adds the label; clearing
    /// the last remaining intent removes it in the same patch. The annotation
    /// write and the label are one resourceVersion-guarded merge patch, so no
    /// crash can leave an intent invisible to the periodic label query.
    ///
    /// Clearing an intent with `expected_value` only removes that annotation
    /// when its current value still equals the exact timestamp this operation
    /// wrote. A delayed old Leader therefore cannot erase a newer intent that
    /// the current Leader wrote in the meantime; the resourceVersion CAS in the
    /// same patch makes the check atomic with the write.
    pub(super) async fn patch_pvc_intent(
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
}
