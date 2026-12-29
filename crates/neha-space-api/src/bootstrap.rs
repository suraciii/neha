//! Unauthenticated Space bootstrap metadata (`GET /api/space/bootstrap`).
//!
//! Deliberately carries no `space_id`, `space_name`, or Account/Member data so
//! an unauthenticated caller learns no tenant identity.

use neha::deployment::{AddressMode, DeploymentMode, UxMode};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Where an external service can reach this Space's Webhook ingress
/// (`POST /hooks/v1/{automation_id}`).
///
/// The client reads this capability instead of guessing the topology from
/// the page's hostname, so the Automations page can state honestly whether
/// a Webhook URL will work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "space.ts")]
#[serde(rename_all = "snake_case")]
pub enum WebhookReachability {
    /// A Hosted Space: the ingress answers on the Deployment's public origin.
    Public,
    /// A Local Space reached through a configured external origin (a Relay,
    /// Tailscale, or a reverse proxy). The computer must be awake and Neha
    /// running for a delivery to arrive.
    Relay,
    /// A Local Space with no external origin: only `neha automation fire`
    /// on this machine can trigger the Automation.
    LocalOnly,
}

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
    /// Whether this Deployment requires an email address for Accounts.
    /// Absent from a Space built before the field existed; clients fall back
    /// to `deployment_mode !== "local"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub require_email: Option<bool>,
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
    /// Whether this Space has an Office-to-PDF preview engine. An older Space
    /// omits the field; the client then keeps offering previews, while a Space
    /// that answers false (for example a Hosted image without LibreOffice)
    /// hides the guaranteed-to-fail Office preview action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub document_preview: Option<bool>,
    /// The desktop and Android installers this Deployment offers. A Subdomain
    /// Space page never calls the Control Plane's own config endpoint, so the
    /// same distribution rides along here. Absent from a Space that predates
    /// the field, and absent when the Operator turned native downloads off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_downloads: Option<neha::client_downloads::ClientDownloadsConfig>,
    /// Whether the Operator turned every native download off. Absent from a
    /// Space that predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_downloads_disabled: Option<bool>,
    /// Whether an external service can reach this Space's Webhook ingress.
    /// Absent from a Space built before the field existed; the client then
    /// offers no Webhook setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub webhook_reachability: Option<WebhookReachability>,
    /// The origin a Webhook URL is built on (`<origin>/hooks/v1/<id>`). Absent
    /// when the Space has no external origin to receive deliveries on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub webhook_base_origin: Option<String>,
}
