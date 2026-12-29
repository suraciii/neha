//! The Worker Supervisor's HTTP client and protocol types.
//!
//! This adapter owns the Supervisor wire protocol: request construction, the
//! bounded retry and connect-refusal budgets, reset polling, and Workspace
//! transfer DTOs. The Space runtime keeps its lifecycle state machine and
//! calls through these types.

mod client;
mod config;
mod reset;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
mod transfer;

#[cfg(test)]
mod tests;

pub use client::{SupervisorClient, build_http_client, stop_space_workers};
pub use config::{
    CreateOutcome, DEFAULT_COMPUTE_SETTLE_INTERVAL, ERROR_BACKOFF_MAX, START_RETRY_BACKOFF,
    StartError, StartOutcome, WARN_REPEAT_INTERVAL, WorkerConfig, WorkspaceArchiveTimings,
    workers_disabled_from_env, workers_disabled_from_lookup,
};
pub use neha::cluster::{
    CapacityPressure, CapacitySnapshot, StartPriority, StartWorkerRequest, StartWorkerStatus,
};
pub use reset::{
    ResetError, ResetPoll, ResetPostOutcome, ResetStatus, ResetStatusError, ResetTracking,
};
pub use transfer::{
    ArchiveStatus, CancelArchiveOutcome, RestoreStart, RestoreStatus, TransferPostOutcome,
    TransferState, TransferStatusOutcome,
};
