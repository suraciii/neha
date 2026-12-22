//! The P2P identity file the shell owns.
//!
//! The shell passes a path inside its private files directory; the key is
//! created there atomically with mode 0600 by `neha-p2p` on first use and
//! never leaves the device.

use std::path::{Path, PathBuf};

use neha_p2p::P2pIdentity;

use crate::error::FfiError;

/// Validates the shell-provided identity path.
pub(crate) fn identity_path(raw: &str) -> Result<PathBuf, FfiError> {
    let raw = raw.trim();
    let path = PathBuf::from(raw);
    if raw.is_empty() || path.file_name().is_none() {
        return Err(FfiError::invalid_argument(
            "the identity path must name a file",
        ));
    }
    Ok(path)
}

/// Loads the identity at `path`, creating it with mode 0600 when absent.
pub(crate) fn load_identity(path: &Path) -> Result<P2pIdentity, FfiError> {
    P2pIdentity::load_or_create(path).map_err(|error| FfiError::identity(error.to_string()))
}
