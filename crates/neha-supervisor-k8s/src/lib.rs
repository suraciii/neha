//! The Kubernetes implementation of Neha's internal Supervisor protocol.
//!
//! The crate owns the Kubernetes resources for Worker Pods, Per-Worker PVCs,
//! token Secrets, epoch metadata, and reset Jobs. It deliberately shares no
//! domain types with `neha-space`; the HTTP types here are the wire contract.

mod cache;
pub mod config;
pub mod error;
pub mod http;
pub mod leader;
pub mod supervisor;
mod transfer;

pub use config::{Config, WorkerInjectMode};
pub use error::Error;
pub use http::{
    AppState, ShutdownBudget, ShutdownReport, SupervisorServer, TaskRegistry, router,
    serve_with_shutdown,
};
pub use leader::{FORWARDED_HEADER, FORWARDED_VALUE, LeaderRuntime, LeaderTasks};
pub use supervisor::{StartWorkerOutcome, Supervisor};
