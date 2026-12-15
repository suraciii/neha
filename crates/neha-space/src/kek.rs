//! Deployment keys that seal per-Space master keys.
//!
//! `NEHA_KEK` carries a base64url or hexadecimal key. `NEHA_KEK_FILE` names a
//! raw 32-byte file readable only by its owner; symlinks are rejected, so a
//! Kubernetes deployment supplies the key through the Secret environment. A
//! future KMS provider can implement [`neha_crypto::kek::KekProvider`] without
//! changing the storage contract.
//!
//! The implementation lives in [`neha_crypto::kek`]; this module keeps the
//! Space's existing paths and re-exports.

pub use neha_crypto::kek::*;
