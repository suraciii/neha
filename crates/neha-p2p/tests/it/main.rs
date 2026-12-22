//! Integration tests for the `neha-p2p` crate.
//!
//! Everything runs on loopback with self-hosted relays and self-signed test
//! certificates; no test contacts the public n0 relay, n0 DNS, or the network.

mod bridge;
mod echo;
mod hints;
mod relay;
mod support;
mod tls;
