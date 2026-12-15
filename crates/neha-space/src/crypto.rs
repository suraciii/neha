//! The AES-256-GCM format shared by Vault, auxiliary-secret, and master-key
//! ciphertext.
//!
//! The implementation lives in [`neha_crypto::crypto`]; this module keeps the
//! Space's existing paths and re-exports.

pub use neha_crypto::crypto::*;
