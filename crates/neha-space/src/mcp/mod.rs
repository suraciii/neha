//! The Space-side MCP credential and refresh engine.
//!
//! The protocol client lives in [`neha_mcp::mcp`]; this module adds the
//! Vault-backed credential resolution one Space call needs.

mod refresh;
pub use refresh::*;
