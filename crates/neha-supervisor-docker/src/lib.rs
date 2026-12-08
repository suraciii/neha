//! The local Docker Supervisor behind a Local Space's Hosted Computers.
//!
//! A Local Space has no Docker socket. This crate owns one: it creates, starts,
//! stops, resets, and deletes one container per Hosted Computer, and forwards
//! the Worker's own channel and Bot CLI traffic through a narrow loopback
//! bridge. The Space keeps using the same `/v1/workers` contract it uses for a
//! containerized Hosted Deployment; only the backend changes.
//!
//! The lifecycle logic takes the Docker API as a [`docker::Docker`] trait, so
//! its tests run the same requests against a recorded engine. The bridge is
//! the security boundary: it forwards only Worker and Bot CLI routes, requires
//! a Bearer token, and stamps `Via` plus `X-Forwarded-For` so a container can
//! never use a Local ticket to escalate to the host's pairing path.

pub mod bridge;
pub mod config;
pub mod docker;
pub mod error;
pub mod http;
pub mod platform;
pub mod startup;
pub mod supervisor;
pub mod worker;

pub use config::{Config, Resources};
pub use error::Error;
pub use startup::{Running, StartupError, start};
pub use supervisor::{ResetState, Settings, Supervisor};
