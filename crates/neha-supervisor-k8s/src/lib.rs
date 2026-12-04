//! The Kubernetes implementation of Neha's internal Supervisor protocol.
//!
//! The crate owns the Kubernetes resources for Worker Pods, Per-Worker PVCs,
//! token Secrets, epoch metadata, and reset Jobs. It deliberately shares no
//! domain types with `neha-space`; the HTTP types here are the wire contract.

pub mod config;
pub mod error;
pub mod http;
pub mod protocol;
pub mod supervisor;

pub use config::Config;
pub use error::Error;
pub use http::{AppState, router};
pub use supervisor::Supervisor;
