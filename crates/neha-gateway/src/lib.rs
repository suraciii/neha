//! A stateless, streaming HTTP and WebSocket router for Cluster Spaces.

#![cfg_attr(
    not(any(feature = "postgres", feature = "test-support")),
    allow(dead_code)
)]

mod config;
mod directory;
mod proxy;
pub mod rendezvous;
mod signature;

#[cfg(feature = "postgres")]
mod postgres;

pub use config::{Config, ConfigError};
#[cfg(feature = "test-support")]
pub use directory::MemoryDirectory;
pub use directory::{
    ClusterDirectory, ClusterNode, ClusterSnapshot, DirectoryError, SpacePlacement,
};
#[cfg(not(feature = "test-support"))]
pub use proxy::{RunningGateway, serve};
#[cfg(feature = "test-support")]
pub use proxy::{RunningGateway, serve, serve_with_directory};
pub use signature::GatewaySignature;

#[cfg(feature = "postgres")]
pub use postgres::PostgresDirectory;
