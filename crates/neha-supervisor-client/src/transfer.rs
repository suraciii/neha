//! Supervisor client outcomes. HTTP bodies live in the shared cluster contract.

use std::collections::BTreeMap;

pub use neha::cluster::{
    ArchiveStatusResponse as ArchiveStatus, RestoreStatusResponse as RestoreStatus, TransferState,
};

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
