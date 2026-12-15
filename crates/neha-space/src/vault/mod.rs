//! The Space's historical `crate::vault` paths.
//!
//! The Vault domain engine, its ports, and its tests live in `neha-vault`; this
//! module only re-exports them so the Space's callers keep one path and no
//! second copy of a Vault rule.

mod adapters;

pub(crate) use adapters::VaultSshKeyValidator;
pub use neha_vault::*;

#[cfg(test)]
pub(crate) use neha::redact::{distinct_forms, percent_encoded, redaction_spans};
