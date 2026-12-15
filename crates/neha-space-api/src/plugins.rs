//! Wire shapes for Agent Plugin packages and package index browse results.
//!
//! The views live in [`neha::plugin`] so the domain core and the MCP package
//! adapters share one definition; this module keeps the wire-contract path
//! stable for the client code generator.

pub use neha::plugin::*;
