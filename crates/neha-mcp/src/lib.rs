//! Tool access, MCP clients (Streamable HTTP, OAuth 2.1, sandboxed stdio),
//! Agent Plugin packages, package indexes, skills, egress filtering, and secret
//! redaction.

pub mod auth_state;
pub mod builtin_plugins;
pub mod local;
pub mod mcp;
pub mod net;
pub mod oauth;
pub mod package_index;
pub mod plugins;
pub mod redact;
pub mod skills;
pub mod stdio;
pub mod telemetry;

pub use net::{OutboundAllowEntry, SecurityPolicy};
