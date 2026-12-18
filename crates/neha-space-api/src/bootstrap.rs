//! Unauthenticated Space bootstrap metadata (`GET /api/space/bootstrap`).
//!
//! Deliberately carries no `space_id`, `space_name`, or Account/Member data so
//! an unauthenticated caller learns no tenant identity.

use neha::deployment::{AddressMode, DeploymentMode, UxMode};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The unauthenticated Deployment facts a Space browser page reads before connecting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "space.ts")]
pub struct SpaceBootstrap {
    /// What the Deployment's client surface offers (`single` or `multi`).
    pub ux_mode: UxMode,
    /// How requests reach the Control Plane and Spaces (`single_origin` or `subdomain`).
    pub address_mode: AddressMode,
    /// The Deployment topology (`local`, `standalone`, or `cluster`).
    pub deployment_mode: DeploymentMode,
    /// The Control Plane's authentication origin for this request.
    pub root_origin: String,
    /// Whether this Deployment offers direct (named-recipient) Space
    /// invitations. Absent from a Space built before the field existed; the
    /// client reads that as false, so an older Space keeps only shareable links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub direct_invitations: Option<bool>,
    /// Whether this Deployment permits endpoints on private networks.
    ///
    /// Absent from a Space built before the field existed; a Hosted form then
    /// keeps its neutral wording rather than guessing the policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub allow_private_endpoints: Option<bool>,
    /// Whether this Deployment serves revocable public Page links on its
    /// dedicated public-pages origin. A Local deployment always reads false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub public_pages_enabled: Option<bool>,
}
