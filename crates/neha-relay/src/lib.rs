//! The Neha Local Relay: a stateless tunnel server and the laptop-side client
//! that `neha serve --relay` runs in-process.
//!
//! The crate carries no Space, Control Plane, database, or browser code. The
//! client feature (the default) holds the outbound WebSocket/Yamux tunnel; the
//! server feature builds the standalone `neha-relay` binary.

#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "server")]
pub mod config;
pub mod protocol;
pub mod relay_url;
#[cfg(feature = "server")]
pub mod server;
pub mod tunnel;
