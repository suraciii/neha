//! Tool access, MCP clients (Streamable HTTP and OAuth 2.1), Agent Plugin
//! packages, package indexes, skills, egress filtering, and secret redaction.

pub mod auth_state;
pub mod discovery;
mod host_suffix;
pub mod mcp;
pub mod net;
pub mod oauth;
pub mod package_index;
pub mod plugins;
pub mod public_directory;
pub mod redact;
pub mod skills;
pub mod telemetry;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use mcp::forget_session_scope;
pub use neha::builtin_plugins;
pub use net::{OutboundAllowEntry, SecurityPolicy};

#[cfg(test)]
mod builtin_plugins_tests;
