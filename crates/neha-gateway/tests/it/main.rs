//! Gateway integration tests use one binary and real TCP listeners.

mod pools;
mod resilience;
mod routing;
#[cfg(target_os = "linux")]
mod streaming;
mod support;
mod websocket;
