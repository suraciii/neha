//! Which peers may name a client in `X-Forwarded-For`.
//!
//! The proxy trust and Gateway authentication policy lives in `neha-net`; this
//! module re-exports it so `neha_space::proxy` keeps its existing path.

pub use neha_net::proxy::*;
