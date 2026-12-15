//! The request credential rule shared by the Control Plane and Space HTTP
//! surfaces.
//!
//! The rule lives in `neha-net`; this module re-exports it so
//! `neha_space::credentials` keeps its existing path.

pub use neha_net::credentials::*;
