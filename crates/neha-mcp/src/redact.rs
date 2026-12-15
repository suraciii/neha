//! Compatibility shim for the Vault-owned secret scrubbing and detection.
//!
//! The authoritative implementation lives in `neha::redact`, shared with the
//! Model client, the Space, and the Vault without a cross-crate dependency on
//! `neha-mcp`. This module keeps `neha_mcp::redact::*` paths intact.

pub use neha::redact::*;
