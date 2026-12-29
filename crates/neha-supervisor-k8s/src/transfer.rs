//! The Workspace archive and restore transfer contract.
//!
//! One asynchronous endpoint pair moves a Worker's Workspace PVC to a
//! Space-issued S3 presigned `PUT` and restores it into a fresh PVC. The
//! Supervisor holds no S3 credentials: the short-lived presigned URL and its
//! signed headers travel only in a short-lived Secret mounted as two files, and
//! are deleted as soon as the transfer Job reaches a terminal state. Transfer
//! metadata (`sha256` and compressed byte count) returns through the Worker's
//! Kubernetes termination log instead.
//!
//! Without binary injection, archive Jobs run the Supervisor's current Worker
//! image (`NEHA_WORKER_IMAGE`) so an upgraded Supervisor can archive a silent
//! Worker that stopped on an older image predating the transfer subcommand,
//! and restore Jobs run the image the Space requests, which is also recorded
//! on the fresh PVC for the later Worker start. With injection enabled, both
//! Jobs run the trusted Worker binary image directly and never use a
//! requested business image as the binary carrier.
//!
//! The names, labels, Secret keys, Worker arguments, and JSON wire shapes in
//! this module are the contract between `neha-space`, `neha-computer`, the
//! Supervisor, and the deployment NetworkPolicies.

use k8s_openapi::api::core::v1::Pod;
pub use neha::cluster::transfer::{
    ArchiveMetadata, ArchiveRequest, ArchiveStatusResponse, RestoreRequest, RestoreStatusResponse,
    TransferAcceptedResponse, TransferState, encode_transfer_headers, parse_archive_metadata,
};

/// Label that distinguishes ordinary Worker resources from transfer Jobs.
pub const ROLE_LABEL: &str = "neha.role";
/// Index label on a Worker PVC that participates in (or kept metadata from) a
/// transfer. Reconciliation lists only PVCs with this label instead of every
/// Worker PVC in the namespace.
pub const TRANSFER_LABEL: &str = "neha.transfer";
/// The role of Worker Pods, reset Jobs, and token Secrets.
pub const WORKER_ROLE: &str = "worker";
/// The role of archive/restore Jobs, their Pods, and their credential Secrets.
pub const TRANSFER_ROLE: &str = "transfer";
/// PVC annotation recording the latest accepted archive generation.
pub const ARCHIVE_GENERATION_ANNOTATION: &str = "neha.archive-generation";
/// PVC annotation recording the latest accepted restore generation.
pub const RESTORE_GENERATION_ANNOTATION: &str = "neha.restore-generation";
/// Job label recording the archive generation.
pub const ARCHIVE_GENERATION_LABEL: &str = "neha.archive-generation";
/// Job label recording the restore generation.
pub const RESTORE_GENERATION_LABEL: &str = "neha.restore-generation";
/// PVC annotation carrying an unresolved archive intent (`timestamp:generation`).
pub const ARCHIVE_INTENT_ANNOTATION: &str = "neha.archive-intent";
/// PVC annotation carrying an unresolved restore intent (`timestamp:generation`).
pub const RESTORE_INTENT_ANNOTATION: &str = "neha.restore-intent";
/// PVC annotation recording the observed restore state (`"running"`,
/// `"complete"`, or `"failed"`), aligned with the reset state annotation.
pub const RESTORE_STATE_ANNOTATION: &str = "neha.restore-state";
/// Prefix of an archive Job name.
pub const ARCHIVE_JOB_PREFIX: &str = "neha-archive-";
/// Prefix of a restore Job name.
pub const RESTORE_JOB_PREFIX: &str = "neha-restore-";
/// Prefix of a transfer credential Secret name.
pub const TRANSFER_SECRET_PREFIX: &str = "neha-xfer-tok-";
/// Where the transfer Job mounts its credential Secret.
pub const XFER_MOUNT_PATH: &str = "/run/neha-xfer";
/// Environment variable naming the credential directory inside the Job.
pub const XFER_DIR_ENV: &str = "NEHA_XFER_DIR";
/// Environment variable carrying the expected archive digest for a restore.
pub const XFER_SHA256_ENV: &str = "NEHA_XFER_SHA256";
/// Secret data key holding the presigned URL as one line of text.
pub const XFER_URL_KEY: &str = "url";
/// Secret data key holding the signed headers as a JSON object string.
pub const XFER_HEADERS_KEY: &str = "headers";
/// The archive-pack subcommand.
pub const ARCHIVE_PACK_ARG: &str = "--internal-archive-pack";
/// The archive-unpack subcommand.
pub const ARCHIVE_UNPACK_ARG: &str = "--internal-archive-unpack";
/// Upper bound on one archive Job's continuous runtime (30 minutes).
pub const ARCHIVE_ACTIVE_DEADLINE_SECONDS: i64 = 1800;
/// Upper bound on one restore Job's continuous runtime (300 seconds).
///
/// Space's `RESTORE_TIMEOUT` is five minutes (300 seconds) from the restore
/// request; the Job deadline aligns with that budget so an over-running
/// restore fails instead of outliving it. Space treats a timed-out restore as
/// failed and retries its cleanup after the Job reaches its terminal state.
pub const RESTORE_ACTIVE_DEADLINE_SECONDS: i64 = 300;
/// Which transfer one archive or restore Job performs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// Compress the Workspace PVC and `PUT` it to the presigned URL.
    Archive,
    /// Download the archive from the presigned URL into a fresh PVC.
    Restore,
}

impl TransferKind {
    /// The PVC/job label recording this transfer's generation.
    #[must_use]
    pub const fn generation_label(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_GENERATION_LABEL,
            Self::Restore => RESTORE_GENERATION_LABEL,
        }
    }

    /// The PVC annotation recording this transfer's generation.
    #[must_use]
    pub const fn generation_annotation(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_GENERATION_ANNOTATION,
            Self::Restore => RESTORE_GENERATION_ANNOTATION,
        }
    }

    /// The PVC annotation carrying this transfer's unresolved intent.
    #[must_use]
    pub const fn intent_annotation(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_INTENT_ANNOTATION,
            Self::Restore => RESTORE_INTENT_ANNOTATION,
        }
    }

    /// The canonical prefix shared by this transfer's Job names.
    #[must_use]
    pub const fn job_prefix(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_JOB_PREFIX,
            Self::Restore => RESTORE_JOB_PREFIX,
        }
    }

    /// The Worker argument that runs this transfer.
    #[must_use]
    pub const fn worker_arg(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_PACK_ARG,
            Self::Restore => ARCHIVE_UNPACK_ARG,
        }
    }

    /// The canonical Job name for one Computer and generation.
    #[must_use]
    pub fn job_name(self, computer: &str, generation: u64) -> String {
        format!("{}{computer}-g{generation}", self.job_prefix())
    }

    /// The Job's active deadline, aligned with its caller's timeout.
    #[must_use]
    pub const fn active_deadline_seconds(self) -> i64 {
        match self {
            Self::Archive => ARCHIVE_ACTIVE_DEADLINE_SECONDS,
            Self::Restore => RESTORE_ACTIVE_DEADLINE_SECONDS,
        }
    }
}

/// The canonical transfer Job name for one Computer and generation.
#[must_use]
pub fn transfer_job_name(kind: TransferKind, computer: &str, generation: u64) -> String {
    kind.job_name(computer, generation)
}

/// The canonical transfer credential Secret name for one Computer and generation.
///
/// The name does not distinguish archive from restore: a computer has at most
/// one active transfer at a time, and a new generation names a new Secret.
#[must_use]
pub fn transfer_secret_name(computer: &str, generation: u64) -> String {
    format!("{TRANSFER_SECRET_PREFIX}{computer}-g{generation}")
}

/// Parses a canonical decimal generation suffix after a prefix ending in `-g`,
/// refusing zero-padded or signed spellings so `g01` can never be confused
/// with `g1`.
fn canonical_generation(name: &str, prefix: &str) -> Option<u64> {
    let suffix = name.strip_prefix(prefix)?;
    let generation = suffix.parse::<u64>().ok()?;
    (generation.to_string() == suffix).then_some(generation)
}

/// Parses a canonical transfer Job name for one Computer.
#[must_use]
pub fn transfer_job_parts(name: &str, computer: &str) -> Option<(TransferKind, u64)> {
    for kind in [TransferKind::Archive, TransferKind::Restore] {
        let prefix = format!("{}{computer}-g", kind.job_prefix());
        if let Some(generation) = canonical_generation(name, &prefix) {
            return Some((kind, generation));
        }
    }
    None
}

/// Parses a canonical transfer Secret name for one Computer.
#[must_use]
pub fn transfer_secret_generation(name: &str, computer: &str) -> Option<u64> {
    let prefix = format!("{TRANSFER_SECRET_PREFIX}{computer}-g");
    canonical_generation(name, &prefix)
}

/// Returns the termination message of the first container of a Pod.
#[must_use]
pub fn pod_termination_message(pod: &Pod) -> Option<&str> {
    pod.status
        .as_ref()
        .and_then(|status| status.container_statuses.as_ref())
        .and_then(|statuses| statuses.first())
        .and_then(|status| status.state.as_ref())
        .and_then(|state| state.terminated.as_ref())
        .and_then(|terminated| terminated.message.as_deref())
}

fn pod_container_exit_failed(pod: &Pod) -> bool {
    pod.status
        .as_ref()
        .and_then(|status| status.container_statuses.as_ref())
        .and_then(|statuses| statuses.first())
        .and_then(|status| status.state.as_ref())
        .and_then(|state| state.terminated.as_ref())
        .is_some_and(|terminated| terminated.exit_code != 0)
}

/// Returns whether a restore Pod reports an explicit failure.
///
/// A failed Pod phase, a container that exited non-zero, or a JSON error object
/// in the termination log all count; the Job condition alone may lag behind
/// the Pod observation by a watch event.
#[must_use]
pub fn restore_pod_failed(pod: &Pod) -> bool {
    let phase_failed = pod
        .status
        .as_ref()
        .and_then(|status| status.phase.as_deref())
        == Some("Failed");
    if phase_failed || pod_container_exit_failed(pod) {
        return true;
    }
    let Some(message) = pod_termination_message(pod).map(str::trim) else {
        return false;
    };
    if message.is_empty() {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(message)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .is_some_and(|object| object.get("error").is_some_and(|error| !error.is_null()))
}

/// Reads the archive metadata from a completed archive Pod.
///
/// A Pod whose phase failed or whose container exited non-zero yields `None`,
/// matching an absent or malformed termination message.
#[must_use]
pub fn archive_pod_metadata(pod: &Pod) -> Option<ArchiveMetadata> {
    let phase_failed = pod
        .status
        .as_ref()
        .and_then(|status| status.phase.as_deref())
        == Some("Failed");
    if phase_failed || pod_container_exit_failed(pod) {
        return None;
    }
    parse_archive_metadata(pod_termination_message(pod))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_names_reject_zero_padded_and_foreign_generations() {
        let computer = "01a22191-0000-7000-8000-000000000000";
        assert_eq!(
            transfer_job_parts(&format!("neha-archive-{computer}-g12"), computer),
            Some((TransferKind::Archive, 12))
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-restore-{computer}-g3"), computer),
            Some((TransferKind::Restore, 3))
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-archive-{computer}-g012"), computer),
            None
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-archive-{computer}-g+1"), computer),
            None
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-clean-{computer}-g1"), computer),
            None
        );
        assert_eq!(
            transfer_secret_generation(&format!("neha-xfer-tok-{computer}-g7"), computer),
            Some(7)
        );
        assert_eq!(
            transfer_secret_generation(&format!("neha-xfer-tok-{computer}-g07"), computer),
            None
        );
        assert_eq!(
            transfer_secret_generation(&format!("neha-tok-{computer}"), computer),
            None
        );
    }
}
