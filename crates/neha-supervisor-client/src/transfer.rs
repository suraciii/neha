//! The Supervisor Workspace transfer contract DTOs.
//!
//! The Space signs one S3 object request and hands the URL and signed headers
//! to the Supervisor's independent archive and restore endpoints. The wire
//! shapes mirror `crates/neha-supervisor-k8s/src/transfer.rs`; this client
//! crate keeps its own copy so the Supervisor stays independent of the Space.
//! The presigned URL and its headers are never logged or recorded.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The state the Supervisor reports for one transfer Job.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// No transfer has been recorded for this Computer.
    None,
    /// The transfer Job is running or pending.
    Running,
    /// The transfer Job completed successfully.
    Complete,
    /// The transfer Job failed, timed out, or produced unusable metadata.
    Failed,
}

/// One archive status read from the Supervisor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchiveStatus {
    /// The transfer state.
    pub state: TransferState,
    /// The archive generation recorded on the PVC.
    pub generation: u64,
    /// The verified archive SHA-256, once completed.
    pub sha256: Option<String>,
    /// The verified archive length, once completed.
    pub bytes: Option<u64>,
}

/// One restore status read from the Supervisor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreStatus {
    /// The transfer state.
    pub state: TransferState,
    /// The restore generation recorded on the fresh PVC.
    pub generation: u64,
}

/// What one Supervisor transfer status read answered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferStatusOutcome<T> {
    /// The Supervisor answered with a status.
    Status(T),
    /// The Supervisor holds no PVC or does not implement the endpoint.
    Missing,
    /// The Supervisor answered with a malformed status.
    Invalid(String),
    /// The Supervisor could not be reached or refused the read.
    Unavailable(String),
}

/// What one Supervisor transfer POST answered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferPostOutcome {
    /// The Supervisor accepted the transfer generation.
    Accepted,
    /// The endpoint is absent (older Supervisor) or the Worker does not exist.
    Missing,
    /// The request conflicts with durable Supervisor state.
    Conflict(String),
    /// The request was refused as malformed or unauthorized.
    Rejected(String),
    /// A transient failure or lost answer; the caller may retry the same
    /// generation because both transfer endpoints are idempotent per
    /// generation.
    Unavailable(String),
}

/// What one Supervisor archive cancellation answered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CancelArchiveOutcome {
    /// The Supervisor confirmed no uncommitted archive upload remains, so the
    /// Space may roll its ledger back to `active` and reuse the PVC.
    Cancelled,
    /// The Supervisor refused cancellation (the archive completed or its
    /// generation changed); the Space must keep its original polling path and
    /// must not release the volume.
    Refused(String),
    /// An older Supervisor does not implement archive cancellation
    /// (`404`/`405`); the Space keeps its original polling path.
    Unsupported,
    /// Any other answer; the Space keeps its original polling path.
    Failed(String),
}

/// The values one restore request carries besides the client's own Space,
/// public host, and image settings.
pub struct RestoreStart<'a> {
    /// The restore generation recorded on the fresh PVC.
    pub generation: i64,
    /// The Computer's Workspace path in the Space's data model.
    pub workspace: &'a str,
    /// The Computer token the restored Worker connects out with.
    pub token: &'a str,
    /// The short-lived presigned `GET` URL.
    pub download_url: &'a str,
    /// The signed headers for the download.
    pub download_headers: &'a BTreeMap<String, String>,
    /// The archive SHA-256 the Job must verify before unpacking.
    pub sha256: &'a str,
}

#[derive(Serialize)]
pub(crate) struct ArchiveWireRequest {
    pub(crate) space_id: Option<String>,
    pub(crate) workspace: String,
    pub(crate) public_host: Option<String>,
    pub(crate) generation: u64,
    pub(crate) url: String,
    pub(crate) headers: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub(crate) struct RestoreWireRequest {
    pub(crate) space_id: Option<String>,
    pub(crate) workspace: String,
    pub(crate) public_host: Option<String>,
    pub(crate) token: String,
    pub(crate) image: Option<String>,
    pub(crate) generation: u64,
    pub(crate) download_url: String,
    pub(crate) download_headers: BTreeMap<String, String>,
    pub(crate) sha256: String,
}

#[derive(Deserialize)]
pub(crate) struct TransferAcceptedWire {
    #[allow(dead_code)]
    pub(crate) generation: u64,
}

#[derive(Deserialize)]
pub(crate) struct ArchiveStatusWire {
    pub(crate) state: TransferState,
    pub(crate) generation: u64,
    #[serde(default)]
    pub(crate) sha256: Option<String>,
    #[serde(default)]
    pub(crate) bytes: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct RestoreStatusWire {
    pub(crate) state: TransferState,
    pub(crate) generation: u64,
}
