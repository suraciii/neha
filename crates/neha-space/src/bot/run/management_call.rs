//! Pure identity rules for one Space management tool call.
//!
//! The fingerprint a management call records is derived from the typed call
//! alone, so a replayed action and the delivery layer agree without sharing a
//! command plane.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha_loop::tools::SpaceManagementCall;
use sha2::{Digest, Sha256};

/// Returns the digest of one management call, stable across a replay.
pub(crate) fn tool_fingerprint(call: &SpaceManagementCall) -> String {
    let bytes = serde_json::to_vec(call).unwrap_or_default();
    let digest = Sha256::digest(bytes);
    format!("v1:{}", URL_SAFE_NO_PAD.encode(digest))
}
