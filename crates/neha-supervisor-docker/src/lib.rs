//! The Docker Supervisor behind Neha's Hosted Computers (Local and Standalone).
//!
//! A Space has no Docker socket. This crate owns one: it creates, starts,
//! stops, resets, and deletes one container per Hosted Computer.
//!
//! - In [`RuntimeMode::Local`] (default), it serves a desktop Local Space with
//!   a loopback control API, a narrow bridge proxy (`bridge`), per-Computer
//!   named volumes, and `neha.local.supervisor=1` ownership isolation.
//! - In [`RuntimeMode::Standalone`], it serves a containerized/single-host
//!   deployment with pre-existing Docker networks (`EgressMode`), symlink-safe
//!   host bind mounts or shared named-volume `Subpath` storage (`workspace`),
//!   and graceful shutdown that leaves running Workers untouched.
//!
//! The lifecycle logic takes the Docker API as a [`docker::Docker`] trait, so
//! its tests run the same requests against a recorded engine.

pub mod bridge;
#[cfg(feature = "bin")]
pub mod cli;
pub mod config;
pub mod docker;
pub mod error;
pub mod http;
pub mod platform;
pub mod startup;
pub mod supervisor;
pub mod worker;
pub mod worker_bin;
pub mod workspace;

pub use config::{Config, EgressMode, Resources, RuntimeMode, StandaloneConfig, StorageBackend};
pub use error::Error;
pub use neha::cluster::ResetState;
pub use startup::{Running, StartupError, start};
pub use supervisor::{Settings, StartWorkerOutcome, Supervisor};
