//! The outbound address policy for Space-configured HTTP endpoints.
//!
//! The policy lives in `neha-net`; this module re-exports it so
//! `neha_mcp::net` keeps its existing path.

pub use neha_net::net::*;
