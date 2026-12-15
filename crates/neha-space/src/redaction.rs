//! Compatibility shim for high-confidence credential recognition.
//!
//! The hand-written scan lives in `neha::redact`, beside the Vault-owned
//! [`crate::vault::SecretSet`] scrubbing rules. This module keeps the Space's
//! `crate::redaction::*` paths.

#[allow(unused_imports)]
pub(crate) use neha::redact::{has_api_key, has_credential, has_private_key, mask};
