//! Host-side wrapper around the shared Push Relay runtime.
//!
//! The runtime state, limits, wake fanout, and protocol models live in
//! `neha-push-relay`; this module keeps the Host `relay_url` resolution and
//! re-exports the shared API at the existing path.

pub use neha_push_relay::*;

use super::ControlPlane;

/// Returns the public Push Relay base URL this Host advertises to Spaces.
#[must_use]
pub fn public_relay_url(control_plane: &ControlPlane) -> Option<String> {
    control_plane
        .push_relay
        .public_relay_url_for(&control_plane.sharing_origin())
}
