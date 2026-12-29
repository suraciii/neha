//! Content hashes and the presigned part manifest shared by archive transfers.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The unpadded final part may be smaller than this size.
pub const ARCHIVE_PART_SIZE: u64 = 64 * 1024 * 1024;
/// A manifest describes at most 64 GiB of compressed data.
pub const MAX_ARCHIVE_PARTS: usize = 1024;

/// One presigned PUT, in part-number order. Never log this capability.
#[derive(Clone, Deserialize, Serialize)]
pub struct ArchivePart {
    /// Complete URI, including the query signature.
    pub uri: String,
    /// Headers bound by the signature.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

/// The `parts.json` file mounted by either Supervisor. Neither this file nor
/// its enclosing request carries the storage service's signing key.
#[derive(Clone, Deserialize, Serialize)]
pub struct ArchiveParts {
    /// Compressed bytes per full part.
    pub part_size_bytes: u64,
    /// Entry zero authorizes part number one.
    pub multipart_parts: Vec<ArchivePart>,
}

/// The metadata an archive Job reports through its termination log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveMetadata {
    /// Lowercase hex SHA-256 of the archive object.
    pub sha256: String,
    /// Compressed byte count of the archive object.
    pub bytes: u64,
    /// Number of successfully uploaded parts for a multipart transfer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parts: Option<u32>,
}

/// Returns the lowercase hex SHA-256 digest that names one byte sequence.
#[must_use]
pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
