//! Interpretation and canonical validation of observed Kubernetes resources.
//!
//! Predicates classify observed Pods, Jobs, PVCs, Secrets, and ConfigMaps;
//! parsers read their annotations; validators enforce canonical names, labels,
//! ownership, roles, and epochs before a mutation relies on observed state.

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{ConfigMap, PersistentVolumeClaim, Pod, Secret};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::{Resource, ResourceExt};
use neha::cluster::ResetState;

use crate::cache::{job_claim_names, pod_claim_names};
use crate::error::Error;
use crate::transfer::{
    self, ARCHIVE_INTENT_ANNOTATION, RESTORE_INTENT_ANNOTATION, RESTORE_STATE_ANNOTATION,
    TRANSFER_LABEL, TRANSFER_ROLE, TransferKind, TransferState, WORKER_ROLE,
};

use super::naming::{pod_name, pvc_name, reset_job_name, secret_name};
use super::{
    COMPUTER_LABEL, EPOCH_ANNOTATION, INTENT_ANNOTATIONS, ManagedRole, RESET_GENERATION_ANNOTATION,
    RESET_GENERATION_LABEL, RESET_INTENT_ANNOTATION, RESET_STATE_ANNOTATION, SPACE_LABEL,
    TRANSFER_SECRET_CREATION_GRACE_SECONDS, WORKER_LABEL,
};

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
pub(super) fn pod_takeoverable(pod: &Pod, image: &str) -> bool {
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
pub(super) fn log_pod_takeover(pod: &Pod, computer: &str, requested_image: &str) {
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

pub(super) fn pod_uses_pvc(pod: &Pod, claim_name: &str) -> bool {
    pod_claim_names(pod).iter().any(|claim| claim == claim_name)
}

pub(super) fn pod_occupies_pvc(pod: &Pod, claim_name: &str, terminal_job_uids: &[String]) -> bool {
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

pub(super) fn pod_is_terminal(pod: &Pod) -> bool {
    matches!(
        pod.status
            .as_ref()
            .and_then(|status| status.phase.as_deref()),
        Some("Succeeded" | "Failed")
    )
}

/// Whether the scheduler has bound this Pod to a node.
pub(super) fn pod_is_bound(pod: &Pod) -> bool {
    pod.spec
        .as_ref()
        .and_then(|spec| spec.node_name.as_deref())
        .is_some_and(|node| !node.is_empty())
}

/// Whether a Worker Pod is bound to a node and therefore needs no Hold Pod.
pub(super) fn worker_releases_hold(pod: &Pod, computer: &str, space_id: Option<&str>) -> bool {
    pod.name_any() == pod_name(computer)
        && validate_pod_owner(pod, computer, space_id).is_ok()
        && pod.metadata.deletion_timestamp.is_none()
        && !pod_is_terminal(pod)
        && pod_is_bound(pod)
        && pod_uses_pvc(pod, &pvc_name(computer))
}

/// Whether Kubernetes reported this Pending Pod as unschedulable.
pub(super) fn pod_is_unschedulable(pod: &Pod) -> bool {
    let Some(status) = pod.status.as_ref() else {
        return false;
    };
    if status.phase.as_deref() != Some("Pending") {
        return false;
    }
    status.conditions.as_ref().is_some_and(|conditions| {
        conditions.iter().any(|condition| {
            condition.type_ == "PodScheduled"
                && condition.status == "False"
                && condition.reason.as_deref() == Some("Unschedulable")
        })
    })
}

/// Whether this Pod is one of the Supervisor's managed Worker Pods.
///
/// Transfer Job Pods carry the transfer role and reset Job child Pods have
/// Job-derived names, so the Worker role, canonical labels, and deterministic
/// Worker Pod name keep them out of capacity accounting.
pub(super) fn is_managed_worker_pod(pod: &Pod) -> bool {
    if managed_role(pod.meta()).ok() != Some(ManagedRole::Worker) {
        return false;
    }
    let Ok((computer, _)) = canonical_worker(pod.meta()) else {
        return false;
    };
    pod.name_any() == pod_name(&computer)
}

pub(super) fn pod_owned_by(pod: &Pod, uid: &str) -> bool {
    pod.metadata
        .owner_references
        .as_ref()
        .is_some_and(|owners| {
            owners
                .iter()
                .any(|owner| job_owner_reference(owner) && owner.uid == uid)
        })
}

pub(super) fn pod_owned_by_any(pod: &Pod, uids: &[String]) -> bool {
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

pub(super) fn is_owned_worker_job(job: &Job, computer: &str, space_id: Option<&str>) -> bool {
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
pub(super) fn active_job_conflict(jobs: &[Job]) -> Option<Error> {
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

pub(super) fn terminal_job_uids(jobs: &[Job]) -> Vec<String> {
    jobs.iter()
        .filter(|job| job_is_complete(job) || job_is_failed(job))
        .filter_map(|job| job.meta().uid.clone())
        .collect()
}

pub(super) fn job_uses_pvc(job: &Job, claim_name: &str) -> bool {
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

pub(super) fn job_is_complete(job: &Job) -> bool {
    job_condition_true(job, "Complete")
}

pub(super) fn job_is_failed(job: &Job) -> bool {
    job_condition_true(job, "Failed")
}

pub(super) fn job_is_active(job: &Job) -> bool {
    (!job_is_complete(job) && !job_is_failed(job))
        || job
            .status
            .as_ref()
            .and_then(|status| status.active)
            .is_some_and(|active| active > 0)
}

pub(super) fn pvc_epoch(pvc: &PersistentVolumeClaim) -> Result<u64, Error> {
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

pub(super) fn pvc_reset_state(pvc: &PersistentVolumeClaim) -> Result<Option<ResetState>, Error> {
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

pub(super) fn pvc_restore_state(
    pvc: &PersistentVolumeClaim,
) -> Result<Option<TransferState>, Error> {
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

pub(super) fn pvc_reset_generation(pvc: &PersistentVolumeClaim) -> Result<u64, Error> {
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

pub(super) fn pvc_transfer_generation(
    pvc: &PersistentVolumeClaim,
    kind: TransferKind,
) -> Result<u64, Error> {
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

pub(super) fn pvc_intent_generation(
    pvc: &PersistentVolumeClaim,
    annotation: &str,
) -> Result<u64, Error> {
    match annotation {
        RESET_INTENT_ANNOTATION => pvc_reset_generation(pvc),
        ARCHIVE_INTENT_ANNOTATION => pvc_transfer_generation(pvc, TransferKind::Archive),
        RESTORE_INTENT_ANNOTATION => pvc_transfer_generation(pvc, TransferKind::Restore),
        _ => Err(Error::Internal(
            "the Worker intent annotation is invalid".to_owned(),
        )),
    }
}

pub(super) fn ensure_pvc_generations_unchanged(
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

pub(super) fn intent_is_generation_scoped(annotation: &str) -> bool {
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
pub(super) fn observed_restore_state(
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

pub(super) fn has_pvc_intent(pvc: &PersistentVolumeClaim) -> bool {
    pvc.metadata
        .annotations
        .as_ref()
        .is_some_and(|annotations| {
            INTENT_ANNOTATIONS
                .iter()
                .any(|annotation| annotations.contains_key(*annotation))
        })
}

pub(super) fn pvc_has_intent(pvc: &PersistentVolumeClaim, kind: TransferKind) -> bool {
    pvc.metadata
        .annotations
        .as_ref()
        .is_some_and(|annotations| annotations.contains_key(kind.intent_annotation()))
}

pub(super) fn pvc_has_transfer_label(pvc: &PersistentVolumeClaim) -> bool {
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
pub(super) fn transfer_secret_within_creation_grace(secret: &Secret, now: i64) -> bool {
    let Some(created) = secret.metadata.creation_timestamp.as_ref() else {
        return true;
    };
    let age = now.saturating_sub(created.0.as_second());
    age <= i64::try_from(TRANSFER_SECRET_CREATION_GRACE_SECONDS).unwrap_or(i64::MAX)
}

pub(super) fn parse_intent(annotation: &str, value: &str) -> Result<(i64, Option<u64>), Error> {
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

pub(super) fn committed_worker_pod(
    pod: &Pod,
    computer: &str,
    space_id: Option<&str>,
    pvc: &str,
) -> bool {
    pod.name_any() == pod_name(computer)
        && validate_pod_owner(pod, computer, space_id).is_ok()
        && pod_uses_pvc(pod, pvc)
}

pub(super) fn committed_reset_job(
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

pub(super) fn config_map_epoch(config_map: &ConfigMap) -> Result<u64, Error> {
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

pub(super) fn pvc_space(pvc: &PersistentVolumeClaim) -> Option<String> {
    pvc.metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(SPACE_LABEL))
        .filter(|value| !value.is_empty())
        .cloned()
}

pub(super) fn resource_space(metadata: &ObjectMeta) -> Option<String> {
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

pub(super) fn canonical_worker(metadata: &ObjectMeta) -> Result<(String, Option<String>), Error> {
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

pub(super) fn reconciled_intent_pvc_computer(metadata: &ObjectMeta) -> Result<String, Error> {
    let computer = canonical_worker_computer(metadata)?;
    worker_space(metadata, &computer)?;
    if metadata.name.as_deref() != Some(pvc_name(&computer).as_str()) {
        return Err(Error::Conflict("PVC name is not canonical".to_owned()));
    }
    Ok(computer)
}

pub(super) fn label_value<'a>(metadata: &'a ObjectMeta, key: &str) -> &'a str {
    metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(key))
        .map(String::as_str)
        .unwrap_or("-")
}

pub(super) fn reconciled_pvc_computer(
    metadata: &ObjectMeta,
    space_id: &str,
) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    if metadata.name.as_deref() != Some(pvc_name(&computer).as_str()) {
        return Err(Error::Conflict("PVC name is not canonical".to_owned()));
    }
    Ok(computer)
}

pub(super) fn reconciled_secret_computer(
    metadata: &ObjectMeta,
    space_id: &str,
) -> Result<String, Error> {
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

pub(super) fn reconciled_pod_computer(
    metadata: &ObjectMeta,
    space_id: &str,
) -> Result<String, Error> {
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

pub(super) fn reconciled_job_computer(
    metadata: &ObjectMeta,
    space_id: &str,
) -> Result<String, Error> {
    let computer = reconciled_computer(metadata, space_id)?;
    validate_reconciled_job_name(metadata, &computer)?;
    Ok(computer)
}

fn validate_reconciled_job_name(metadata: &ObjectMeta, computer: &str) -> Result<(), Error> {
    validate_managed_job_identity(metadata, computer).map(|_| ())
}

pub(super) fn validate_reconciled_pvc(
    pvc: &PersistentVolumeClaim,
    space_id: &str,
    computer: &str,
) -> Result<(), Error> {
    if reconciled_pvc_computer(pvc.meta(), space_id)? != computer {
        return Err(Error::Conflict("PVC ownership changed".to_owned()));
    }
    Ok(())
}

pub(super) fn validate_reconciled_secret(
    secret: &Secret,
    space_id: &str,
    computer: &str,
) -> Result<(), Error> {
    if reconciled_secret_computer(secret.meta(), space_id)? != computer {
        return Err(Error::Conflict("Secret ownership changed".to_owned()));
    }
    Ok(())
}

pub(super) fn validate_reconciled_pod(
    pod: &Pod,
    space_id: &str,
    computer: &str,
) -> Result<(), Error> {
    if reconciled_pod_computer(pod.meta(), space_id)? != computer {
        return Err(Error::Conflict("Pod ownership changed".to_owned()));
    }
    Ok(())
}

pub(super) fn validate_reconciled_job(
    job: &Job,
    space_id: &str,
    computer: &str,
) -> Result<(), Error> {
    if reconciled_job_computer(job.meta(), space_id)? != computer {
        return Err(Error::Conflict("Job ownership changed".to_owned()));
    }
    Ok(())
}

pub(super) fn ensure_epoch_not_regressed(recorded: u64, requested: u64) -> Result<(), Error> {
    if requested < recorded {
        return Err(Error::Conflict(format!(
            "epoch {requested} is older than the recorded epoch {recorded}"
        )));
    }
    Ok(())
}

/// Reads the managed role label; an N-1 resource without the label is a Worker.
pub(super) fn managed_role(metadata: &ObjectMeta) -> Result<ManagedRole, Error> {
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

pub(super) fn validate_secret_role(secret: &Secret, expected: ManagedRole) -> Result<(), Error> {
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
pub(super) fn validate_managed_job_identity(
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

pub(super) fn transfer_job_identity(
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

pub(super) fn transfer_secret_identity(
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

pub(super) fn transfer_pod_identity(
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

pub(super) fn validate_pvc_owner(
    pvc: &PersistentVolumeClaim,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    validate_worker_metadata(pvc.meta(), computer, expected_space)
}

pub(super) fn validate_pod_owner(
    pod: &Pod,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    validate_worker_metadata(pod.meta(), computer, expected_space)
}

pub(super) fn validate_secret_owner(
    secret: &Secret,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    validate_worker_metadata(secret.meta(), computer, expected_space)
}

pub(super) fn validate_worker_metadata(
    metadata: &ObjectMeta,
    computer: &str,
    expected_space: Option<&str>,
) -> Result<(), Error> {
    let space = worker_space(metadata, computer)?;
    validate_optional_owner(space.as_deref(), expected_space)
}

pub(super) fn worker_space(metadata: &ObjectMeta, computer: &str) -> Result<Option<String>, Error> {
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

pub(super) fn worker_computer(metadata: &ObjectMeta) -> Result<String, Error> {
    metadata
        .labels
        .as_ref()
        .and_then(|labels| labels.get(COMPUTER_LABEL))
        .cloned()
        .ok_or_else(|| Error::Conflict("Worker ownership labels are missing".to_owned()))
}

/// The UID of the Worker PVC named as a Hold Pod's owner, when one is recorded.
pub(super) fn hold_pvc_uid(pod: &Pod) -> Option<&str> {
    pod.metadata
        .owner_references
        .as_ref()?
        .iter()
        .find_map(|owner| {
            (owner.api_version == "v1" && owner.kind == "PersistentVolumeClaim")
                .then_some(owner.uid.as_str())
        })
}

/// Reads the epoch recorded on a Hold Pod.
pub(super) fn hold_epoch(pod: &Pod) -> Result<u64, Error> {
    pod.metadata
        .annotations
        .as_ref()
        .and_then(|annotations| annotations.get(EPOCH_ANNOTATION))
        .map_or(Ok(0), |value| {
            value
                .parse()
                .map_err(|_| Error::Internal("the Hold Pod epoch is invalid".to_owned()))
        })
}

pub(super) fn validate_space_config_map(
    config_map: &ConfigMap,
    space_id: &str,
) -> Result<(), Error> {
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

pub(super) fn validate_optional_owner(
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
