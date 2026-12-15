//! Pure content hashing shared by the blob store and its callers.

use sha2::{Digest, Sha256};

/// Returns the lowercase hex SHA-256 digest that names one byte sequence.
#[must_use]
pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
