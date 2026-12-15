//! Compatibility shim for the blob store.
//!
//! The blob store implementation lives in the `neha-blob` adapter crate, which
//! keeps `opendal` outside `neha-space`. This module re-exports it under the
//! paths `neha-space` and its callers use: the store and error types, the
//! Workspace archive helpers, the S3 test environment, and the pure SHA-256
//! helper from `neha::blob`.

pub use neha::blob::digest;
pub use neha_blob::blobs::*;
