//! The Space's view of the Supervisor Workspace transfer contract.
//!
//! The Space signs one S3 object request and hands the URL and signed headers
//! to the Supervisor's independent archive and restore endpoints. The wire
//! shapes mirror `crates/neha-supervisor-k8s/src/transfer.rs`; `neha-space`
//! keeps its own copy because the Supervisor crate stays independent of the
//! Space. The presigned URL and its headers are never logged or recorded.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The state the Supervisor reports for one transfer Job.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TransferState {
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
pub(crate) struct ArchiveStatus {
    /// The transfer state.
    pub(crate) state: TransferState,
    /// The archive generation recorded on the PVC.
    pub(crate) generation: u64,
    /// The verified archive SHA-256, once completed.
    pub(crate) sha256: Option<String>,
    /// The verified archive length, once completed.
    pub(crate) bytes: Option<u64>,
}

/// One restore status read from the Supervisor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RestoreStatus {
    /// The transfer state.
    pub(crate) state: TransferState,
    /// The restore generation recorded on the fresh PVC.
    pub(crate) generation: u64,
}

/// What one Supervisor transfer status read answered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TransferStatusOutcome<T> {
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
pub(crate) enum TransferPostOutcome {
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

/// The values one restore request carries besides the client's own Space,
/// public host, and image settings.
pub(crate) struct RestoreStart<'a> {
    /// The restore generation recorded on the fresh PVC.
    pub(crate) generation: i64,
    /// The Computer's Workspace path in the Space's data model.
    pub(crate) workspace: &'a str,
    /// The Computer token the restored Worker connects out with.
    pub(crate) token: &'a str,
    /// The short-lived presigned `GET` URL.
    pub(crate) download_url: &'a str,
    /// The signed headers for the download.
    pub(crate) download_headers: &'a BTreeMap<String, String>,
    /// The archive SHA-256 the Job must verify before unpacking.
    pub(crate) sha256: &'a str,
}

#[derive(Serialize)]
pub(super) struct ArchiveWireRequest {
    pub(super) space_id: Option<String>,
    pub(super) workspace: String,
    pub(super) public_host: Option<String>,
    pub(super) generation: u64,
    pub(super) url: String,
    pub(super) headers: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub(super) struct RestoreWireRequest {
    pub(super) space_id: Option<String>,
    pub(super) workspace: String,
    pub(super) public_host: Option<String>,
    pub(super) token: String,
    pub(super) image: Option<String>,
    pub(super) generation: u64,
    pub(super) download_url: String,
    pub(super) download_headers: BTreeMap<String, String>,
    pub(super) sha256: String,
}

#[derive(Deserialize)]
pub(super) struct TransferAcceptedWire {
    #[allow(dead_code)]
    pub(super) generation: u64,
}

#[derive(Deserialize)]
pub(super) struct ArchiveStatusWire {
    pub(super) state: TransferState,
    pub(super) generation: u64,
    #[serde(default)]
    pub(super) sha256: Option<String>,
    #[serde(default)]
    pub(super) bytes: Option<u64>,
}

#[derive(Deserialize)]
pub(super) struct RestoreStatusWire {
    pub(super) state: TransferState,
    pub(super) generation: u64,
}
