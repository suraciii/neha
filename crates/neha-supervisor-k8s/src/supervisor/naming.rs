//! Canonical Kubernetes resource names, labels, and label selectors.
//!
//! Deterministic names and labels are the identity contract that mutation,
//! reconciliation, and observed-state validation all share.

use std::collections::BTreeMap;

use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;

use crate::error::Error;
use crate::transfer::{self, TRANSFER_LABEL, TRANSFER_ROLE, TransferKind, WORKER_ROLE};

use super::{
    COMPUTER_LABEL, INTENT_LABEL, PURGE_PENDING_LABEL, RESET_GENERATION_LABEL, SPACE_LABEL,
    WORKER_LABEL,
};

/// The role label value of a node-local storage Hold Pod.
const HOLD_ROLE: &str = "hold";

pub(super) fn worker_labels(computer: &str, space_id: Option<&str>) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::from([
        (WORKER_LABEL.to_owned(), "1".to_owned()),
        (COMPUTER_LABEL.to_owned(), computer.to_owned()),
    ]);
    if let Some(space_id) = space_id {
        labels.insert(SPACE_LABEL.to_owned(), space_id.to_owned());
    }
    labels
}

pub(super) fn worker_role_labels(
    computer: &str,
    space_id: Option<&str>,
    role: &str,
) -> BTreeMap<String, String> {
    let mut labels = worker_labels(computer, space_id);
    labels.insert(transfer::ROLE_LABEL.to_owned(), role.to_owned());
    labels
}

/// Labels of a node-local storage Hold Pod.
///
/// A Hold Pod deliberately carries no `neha.worker=1` label: it is neither a
/// Worker capacity slot nor a Worker-shaped resource for purge and lifecycle
/// queries. Its role label keeps it out of transfer selectors as well.
pub(super) fn hold_labels(computer: &str, space_id: Option<&str>) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::from([
        (transfer::ROLE_LABEL.to_owned(), HOLD_ROLE.to_owned()),
        (COMPUTER_LABEL.to_owned(), computer.to_owned()),
    ]);
    if let Some(space_id) = space_id {
        labels.insert(SPACE_LABEL.to_owned(), space_id.to_owned());
    }
    labels
}

pub(super) fn reset_job_labels(
    computer: &str,
    space_id: Option<&str>,
    generation: u64,
) -> BTreeMap<String, String> {
    let mut labels = worker_role_labels(computer, space_id, WORKER_ROLE);
    labels.insert(RESET_GENERATION_LABEL.to_owned(), generation.to_string());
    labels
}

pub(super) fn transfer_job_labels(
    kind: TransferKind,
    computer: &str,
    space_id: Option<&str>,
    generation: u64,
) -> BTreeMap<String, String> {
    let mut labels = worker_role_labels(computer, space_id, TRANSFER_ROLE);
    labels.insert(kind.generation_label().to_owned(), generation.to_string());
    labels
}

pub(super) fn reset_job_name(computer: &str, generation: u64) -> String {
    format!("neha-clean-{computer}-g{generation}")
}

pub(super) fn space_selector(space_id: &str) -> String {
    format!("{WORKER_LABEL}=1,{SPACE_LABEL}={space_id}")
}

pub(super) fn transfer_selector() -> String {
    format!("{WORKER_LABEL}=1,{}={TRANSFER_ROLE}", transfer::ROLE_LABEL)
}

pub(super) fn hold_selector() -> String {
    format!("{}={HOLD_ROLE}", transfer::ROLE_LABEL)
}

pub(super) fn transfer_pvc_selector() -> String {
    format!("{WORKER_LABEL}=1,{TRANSFER_LABEL}=1")
}

pub(super) fn computer_selector(computer: &str) -> String {
    format!("{COMPUTER_LABEL}={computer}")
}

pub(super) fn intent_selector() -> String {
    format!("{INTENT_LABEL}=1")
}

pub(super) fn purge_pending_selector() -> String {
    format!("{PURGE_PENDING_LABEL}=1")
}

pub(super) fn pod_name(computer: &str) -> String {
    format!("neha-worker-{computer}")
}

pub(super) fn pvc_name(computer: &str) -> String {
    format!("neha-ws-{computer}")
}

pub(super) fn hold_pod_name(computer: &str) -> String {
    format!("neha-hold-{computer}")
}

/// Parses and validates one canonical Hold Pod identity.
///
/// A Hold Pod carries the role, Computer, and optional Space labels, never the
/// Worker label, and its name is derived from the Computer.
pub(super) fn hold_identity(metadata: &ObjectMeta) -> Result<(String, Option<String>), Error> {
    let labels = metadata
        .labels
        .as_ref()
        .ok_or_else(|| Error::Conflict("Hold ownership labels are missing".to_owned()))?;
    if labels.get(transfer::ROLE_LABEL).map(String::as_str) != Some(HOLD_ROLE)
        || labels.contains_key(WORKER_LABEL)
    {
        return Err(Error::Conflict("Hold ownership labels changed".to_owned()));
    }
    let computer = labels
        .get(COMPUTER_LABEL)
        .cloned()
        .ok_or_else(|| Error::Conflict("Hold ownership changed".to_owned()))?;
    let parsed = uuid::Uuid::parse_str(&computer)
        .map_err(|_| Error::Conflict("Hold Computer label is invalid".to_owned()))?;
    if parsed.to_string() != computer {
        return Err(Error::Conflict(
            "Hold Computer label is not canonical".to_owned(),
        ));
    }
    if metadata.name.as_deref() != Some(hold_pod_name(&computer).as_str()) {
        return Err(Error::Conflict("Hold Pod name is not canonical".to_owned()));
    }
    Ok((
        computer,
        labels
            .get(SPACE_LABEL)
            .filter(|value| !value.is_empty())
            .cloned(),
    ))
}

pub(super) fn secret_name(computer: &str) -> String {
    format!("neha-tok-{computer}")
}

pub(super) fn config_map_name(space_id: &str) -> String {
    format!("neha-space-epoch-{space_id}")
}

pub(super) fn computer_from_name(name: &str) -> Result<String, Error> {
    name.strip_prefix("neha-ws-")
        .map(str::to_owned)
        .ok_or_else(|| Error::Internal("a Worker PVC has an invalid name".to_owned()))
}
