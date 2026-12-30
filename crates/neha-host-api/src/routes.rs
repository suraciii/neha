//! Wire shapes for the Control Plane's HTTP endpoints (`/api/host/*`).

use neha::deployment::{AddressMode, DeploymentMode, UxMode};
use neha::id::Id;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::RegistrationMode;
use crate::providers::{
    AdminCatalogVendor, AdminModelView, AdminPreviewModelView, AdminProviderView,
};
use crate::store::{HostAccount, HostDeploymentConfig, HostInvitation, HostSpace};

/// The Deployment's public configuration, and the signed-in Account when one exists.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DeploymentConfig {
    pub initialized: bool,
    pub ux_mode: UxMode,
    pub address_mode: AddressMode,
    pub require_email: bool,
    pub email_delivery: bool,
    pub email_otp_enabled: bool,
    /// Whether this Deployment offers direct (named-recipient) Space
    /// invitations. Optional on the wire so an N-1 client still decodes; a
    /// server that predates the field sends none, which clients read as false
    /// and keep the shareable-link-only form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub direct_invitations: Option<bool>,
    pub registration_mode: RegistrationMode,
    pub default_space_quota: u32,
    /// Whether the deployment grants a new Account an initial credit once it
    /// verifies its email. Optional on the wire so an N-1 client still decodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub initial_credit_enabled: Option<bool>,
    pub passkey_enabled: bool,
    pub default_space_id: Option<Id>,
    /// The default Space's readable name, when one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_name: Option<String>,
    pub root_origin: String,
    pub domain: String,
    /// The external HTTPS origin a Local Space also serves, when its operator
    /// configured a trusted TLS proxy. Absent on every other deployment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub external_origin: Option<String>,
    /// `local`, `standalone`, or `cluster`. A server that predates the field
    /// sends none; the client treats that as hosted, never as Local.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deployment_mode: Option<DeploymentMode>,
    /// Whether this Deployment offers Browser connect. A server that predates
    /// the field sends none, and the client offers nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub connect_enabled: Option<bool>,
    /// Whether this deployment runs self-hosted direct access (`--direct`). A
    /// server that predates the field sends none, which reads as false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub direct_access: Option<bool>,
    /// The optional HTTPS or `mailto:` destination where a Space Owner or an
    /// Admin asks the Operator for more Deployment credit. Absent keeps every
    /// client's existing wording without an action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub billing_support_url: Option<String>,
    /// Whether the deployment admits password sign-in. A server that predates
    /// the field sends none, which reads as `true` so every earlier client
    /// keeps offering the form it always offered.
    #[serde(default = "password_login_default")]
    pub password_login: bool,
    /// The external identity providers this deployment configured, in the
    /// order the sign-in page lists them. Empty means the deployment offers no
    /// external sign-in, and the client shows nothing about it.
    #[serde(default)]
    pub external_providers: Vec<ExternalProviderView>,
    /// Whether Operators may assign an independent custom HTTPS domain to
    /// individual Spaces on this multi-Space deployment. Absent on servers
    /// that predate the field, which clients read as false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub allow_custom_space_domains: Option<bool>,
    /// What the Hosted Console may show on this deployment and for the
    /// signed-in Account. Optional on the wire so an N-1 client still decodes;
    /// a server that predates the field sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub console: Option<ConsoleCapabilities>,
    /// The desktop and Android installers this Deployment offers. Absent when
    /// the Operator turned native downloads off, and absent from a server that
    /// predates the field, which the client reads as the official releases page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_downloads: Option<neha::client_downloads::ClientDownloadsConfig>,
    /// Whether the Operator turned every native download off. Absent keeps an
    /// earlier deployment's wording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_downloads_disabled: Option<bool>,
    pub account: Option<HostAccount>,
}

/// The default for a server that predates the `password_login` field.
fn password_login_default() -> bool {
    true
}

/// One top-level section of the Hosted Console.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum ConsoleSection {
    /// The Spaces the Account belongs to, and creating new ones.
    Spaces,
    /// Invitations the Account received.
    Invitations,
    /// The Account's Deployment credit balance, grant ledger, and cross-Space spend.
    Billing,
    /// The Account's own credentials, email, identities, sessions, and devices.
    Account,
    /// Deployment administration, for an Operator only.
    Admin,
}

/// What the Hosted Console offers on one deployment and to one Account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConsoleCapabilities {
    /// The section the Console opens on.
    pub default_section: ConsoleSection,
    /// The Space listing capability.
    pub spaces: ConsoleSpacesCapability,
    /// The received-invitations capability.
    pub invitations: ConsoleInvitationsCapability,
    /// The Account billing capability, present when multi-Space hosted billing is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub billing: Option<ConsoleBillingCapability>,
    /// The Account page capability.
    pub account: ConsoleAccountCapability,
    /// Deployment administration, present only for an Operator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub administration: Option<ConsoleAdminCapabilities>,
}

/// Whether the Account's Console exposes the self-service Billing view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConsoleBillingCapability {
    /// Whether the Console shows the Billing section.
    pub visible: bool,
}

/// The Spaces a Console shows and whether the Account may create one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConsoleSpacesCapability {
    /// Whether the Console lists Spaces at all.
    pub visible: bool,
    /// Whether the Account may create a Space.
    pub can_create: bool,
}

/// The invitations addressed to the Account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConsoleInvitationsCapability {
    /// Whether the Console shows a received-invitations inbox.
    pub received: bool,
    /// Whether the Account may join a Space through an invitation link.
    pub can_join_by_link: bool,
    /// How many invitations wait for the Account.
    pub pending_count: u32,
}

/// The Account's own security and session pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConsoleAccountCapability {
    /// Whether the Account may manage its credentials.
    pub credentials: bool,
    /// Whether the Account may change its email address.
    pub email: bool,
    /// Whether the Account may manage its external identities.
    pub external_identities: bool,
    /// Whether the Account may list and revoke its sessions.
    pub sessions: bool,
    /// Whether the Account may list and revoke its devices.
    pub devices: bool,
}

/// The deployment administration pages an Operator may open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConsoleAdminCapabilities {
    /// Whether the Operator may list Accounts.
    pub accounts: bool,
    /// Whether the Operator may change admission settings.
    pub admission: bool,
    /// Whether the Operator may manage Account invitations.
    pub account_invitations: bool,
    /// Whether the Operator may manage every Space.
    pub spaces: bool,
    /// Whether the Operator may configure hosted Models.
    pub models: bool,
    /// Whether the Operator may manage Deployment plugin settings and OAuth clients.
    pub plugins: bool,
    /// Whether the Operator may grant credits.
    pub credits: bool,
    /// Whether the Operator may manage hosted compute.
    pub hosted_compute: bool,
    /// Whether the Operator may read the system status.
    pub system: bool,
}

/// One external identity provider the deployment offers.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ExternalProviderView {
    /// The provider identifier its sign-in routes and links use.
    pub id: String,
    /// `google`, `github`, `microsoft`, or `oidc`.
    pub kind: String,
    /// The name the sign-in button shows.
    pub display_name: String,
}

/// One external identity the signed-in Account has linked.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct LinkedIdentityView {
    /// The link's identifier.
    pub id: Id,
    /// The configured provider this identity belongs to.
    pub provider_id: String,
    /// `google`, `github`, `microsoft`, or `oidc`.
    pub kind: String,
    /// The name the Account security page shows for the provider.
    pub display_name: String,
    /// The address the provider reported when the link was last used.
    pub email: Option<String>,
    /// When the link was made.
    pub created_at: i64,
}

/// The identity one link just added.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct LinkedIdentityResponse {
    /// The provider the new link signs in through.
    pub provider_id: String,
    /// Whether this link also verified the Account's email address.
    #[serde(default)]
    pub verified_email: bool,
}

/// The external identities linked to the signed-in Account.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct IdentitiesResponse {
    /// Every link, oldest first.
    pub identities: Vec<LinkedIdentityView>,
}

/// The answer to an Operator's mail-delivery test.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct MailTestResponse {
    /// Whether the gateway accepted the message.
    pub sent: bool,
}

/// The answer to a request to change the Account's email address.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct EmailChangeResponse {
    /// Whether a six-digit code was sent to the new address.
    pub sent: bool,
    /// The updated Account when the address changed at once.
    pub account: Option<HostAccount>,
}

/// The signed-in Account plus the security facts its account page reads.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostMe {
    #[serde(flatten)]
    pub account: HostAccount,
    pub has_authenticator: bool,
    pub has_password: bool,
    #[serde(default)]
    pub has_passkey: bool,
}

/// The one-time Authenticator enrollment a client scans or types.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AuthenticatorSetup {
    pub uri: String,
    pub secret: String,
    pub algorithm: String,
    pub digits: u32,
    pub period: u32,
}

/// The Account a terminal device code was approved for.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DeviceApprovalResponse {
    pub account: HostAccount,
    pub already_bound: bool,
}

/// One Account row in the Operator's account list.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAccountView {
    #[serde(flatten)]
    pub account: HostAccount,
    pub has_authenticator: bool,
}

/// The Operator's account listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAccountsResponse {
    pub accounts: Vec<AdminAccountView>,
}

/// One Space in the signed-in Account's Space list.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceView {
    #[serde(flatten)]
    pub space: HostSpace,
    pub role: Option<String>,
    pub url: String,
}

/// The signed-in Account's Space listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpacesResponse {
    pub spaces: Vec<SpaceView>,
    /// One verified, available subdomain prefix suggested for a multi-Space
    /// Account that has no Spaces yet and holds Space quota.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_address: Option<String>,
}

/// The answer that creates one Space.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct CreatedSpaceResponse {
    pub space: HostSpace,
}

/// The answer that imports one portable Space archive into a fresh Space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedSpace {
    /// The new Space's identifier.
    pub space_id: Id,
    /// The new Space's readable subdomain prefix.
    pub address: String,
    /// The new Space's readable name.
    pub name: String,
}

/// One Space row in the Operator's Space list.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpaceView {
    pub id: Id,
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub custom_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    pub name: String,
    pub owner_email: String,
    pub status: crate::store::SpaceStatus,
    pub created_at: i64,
    pub deleted_at: Option<i64>,
}

/// The Operator's Space listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpacesResponse {
    pub spaces: Vec<AdminSpaceView>,
}

/// One signed-in client as the Account security page lists it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: Id,
    pub kind: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
    pub current: bool,
}

/// One Account invitation and its one-time link.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct CreatedInvitation {
    pub url: String,
    pub invitation: HostInvitation,
}

/// The Operator's Account invitation listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct InvitationsResponse {
    pub invitations: Vec<HostInvitation>,
}

/// One Space invitation as its named recipient's inbox reports it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ReceivedSpaceInvitationView {
    /// The invitation identifier.
    pub id: Id,
    /// The Space it admits the Account to.
    pub space_id: Id,
    /// The readable Space name.
    pub space_name: String,
    /// The Space's routing address.
    pub space_address: String,
    /// The inviting Account's display name.
    pub inviter: String,
    /// The role the invitation grants; always `member`.
    pub role: String,
    /// When the invitation was made, in Unix microseconds.
    pub created_at: i64,
    /// When it stops being valid, in Unix microseconds.
    pub expires_at: i64,
}

/// The signed-in Account's received Space invitations.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ReceivedSpaceInvitationsResponse {
    /// Every pending invitation addressed to this Account.
    pub invitations: Vec<ReceivedSpaceInvitationView>,
}

/// The Space an Account joined and the URL that opens it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ReceivedSpaceInvitationAccepted {
    /// The Space the Account joined.
    pub space: SpaceView,
    /// The one-time handoff URL that opens the Space.
    pub url: String,
}

/// The Deployment hosted Provider listing and its billing configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProvidersResponse {
    pub config: HostDeploymentConfig,
    pub providers: Vec<AdminProviderView>,
}

/// The Deployment hosted Model listing and its billing configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminModelsResponse {
    pub config: HostDeploymentConfig,
    pub models: Vec<AdminModelView>,
}

/// The catalog vendors a Deployment Provider can connect.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCatalogResponse {
    pub vendors: Vec<AdminCatalogVendor>,
}

/// The answer that connects one Deployment hosted Provider.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProviderCreatedResponse {
    pub provider: AdminProviderView,
    pub models: Vec<AdminModelView>,
}

/// The answer that updates one Deployment hosted Provider.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProviderUpdatedResponse {
    pub provider: AdminProviderView,
}

/// The answer that refreshes one Deployment hosted Provider's Models.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProviderRefreshedResponse {
    pub provider: AdminProviderView,
    pub models: Vec<AdminModelView>,
    pub added_count: usize,
}

/// The Models one endpoint or catalog listed in a read-only preview.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPreviewModelsResponse {
    pub models: Vec<AdminPreviewModelView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub protocol: Option<neha::surface::ProviderProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metadata_vendor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub suggested_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub discovery_mode: Option<String>,
}

/// The answer that updates one Deployment hosted Model.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminModelUpdatedResponse {
    pub model: AdminModelView,
}

/// The Deployment billing configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct BillingConfigResponse {
    pub config: HostDeploymentConfig,
    /// Number of existing catalog-matched Deployment Models whose pricing was
    /// updated when `resync_catalog_prices` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resynced_models: Option<u64>,
}

/// Read-only operational snapshot of the Deployment's effective configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSystemView {
    pub version: String,
    pub schema_version: i64,
    pub deployment_mode: DeploymentMode,
    pub address_mode: AddressMode,
    pub ux_mode: UxMode,
    pub domain: String,
    pub origin: String,
    pub database_backend: String,
    pub storage_backend: String,
    pub require_email: bool,
    pub password_login: bool,
    pub passkey_enabled: bool,
    #[serde(default)]
    pub initial_credit_invited_only: bool,
    pub external_providers: Vec<ExternalProviderView>,
    pub mail_configured: bool,
    pub mail_transport: Option<String>,
    pub mail_from: Option<String>,
    pub workers_enabled: bool,
    pub workers_always_on: bool,
    pub allow_private_endpoints: bool,
    #[serde(default)]
    pub allow_custom_space_domains: bool,
    pub outbound_proxy_configured: bool,
    pub max_spaces: Option<u32>,
    /// The client-installer distribution in effect. It names no host path, so a
    /// Cluster Pod's or a host's directory never reaches the Console.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_downloads: Option<neha::client_downloads::ClientDownloadsStatus>,
}

/// The answer that accepts an Account invitation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AcceptInvitationResponse {
    pub account: HostAccount,
    pub consumed: bool,
}

/// One registration that completed a Space invitation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceInvitationComplete {
    pub account: HostAccount,
    pub url: String,
}

/// A handoff URL the Space page follows.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct UrlResponse {
    pub url: String,
}

/// Where a Space handoff should land the browser once the Space signs it in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum EnterDestination {
    /// The Space's root page.
    #[default]
    Space,
    /// The Space's Settings page.
    Settings,
}

/// The optional body of a Space `enter` request.
///
/// An absent body and `{}` both mean the Space's root, so a client that
/// predates the field keeps its old behavior. Unknown fields are refused so a
/// misspelled destination never silently opens the root.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct EnterSpaceRequest {
    /// Where the handoff should land; absent means the Space's root.
    #[serde(default)]
    pub destination: EnterDestination,
    /// The local display name to use when the Account's default name is taken.
    #[serde(default)]
    #[ts(optional)]
    pub display_name: Option<String>,
}

/// The optional body of a received direct invitation's accept request.
///
/// An absent body and `{}` both keep the Account's default Space display name,
/// so a client that predates the field keeps its old behavior. Unknown fields
/// are refused so a misspelled field never silently falls back to the default.
#[derive(Clone, Debug, Default, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(deny_unknown_fields)]
pub struct AcceptReceivedSpaceInvitationRequest {
    /// The local display name to use when the default one is taken.
    #[serde(default)]
    #[ts(optional)]
    pub display_name: Option<String>,
}

/// The QR link a desktop hands to a phone.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConnectPairResponse {
    /// The one-time nonce riding in the link.
    pub nonce: String,
    /// The external URL the phone opens.
    pub connect_url: String,
    /// How long the nonce stays usable.
    pub expires_in: u64,
}

/// The request for one self-hosted direct pairing code.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export_to = "host.ts")]
pub struct DirectPairRequest {
    /// Whether the code pairs a Remote Local Computer instead of a device.
    #[serde(default)]
    pub computer_pair: bool,
}

/// One self-hosted direct pairing code.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DirectPairResponse {
    /// The `neha-connect/1:` code a device pastes or scans.
    pub code: String,
    /// How long the code stays usable, in seconds.
    pub expires_in: u64,
    /// The opaque handle the issuing Account polls for this code's state.
    ///
    /// It reveals nothing about the code and is readable only by the Account
    /// that minted it. A Space that predates the field sends none; clients
    /// then skip state polling.
    #[serde(default)]
    pub pair_id: String,
}

/// The state of one self-hosted direct pairing code, for the Account that
/// minted it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DirectPairState {
    /// `waiting`, `paired`, or `expired`.
    ///
    /// `paired` is final: a device completed the pairing. `expired` means the
    /// code lapsed unused; an unknown handle answers `404` instead, which a
    /// client may treat the same way.
    pub state: String,
    /// The code's remaining lifetime, in seconds; `0` once it is `expired`.
    pub expires_in: u64,
}

/// A fresh relay grant for one paired device.
///
/// Only a deployment whose relay issues signed tickets answers with this
/// body; a static-token relay answers `204` and the device keeps its token.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DirectRenewGrantResponse {
    /// The `neha-grant/1:` token the device presents to the relay.
    pub relay_token: String,
    /// When the grant stops being accepted, in Unix seconds.
    pub expires_at: u64,
}

impl std::fmt::Debug for DirectRenewGrantResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The relay token is a way in and never belongs in a log line.
        f.debug_struct("DirectRenewGrantResponse")
            .field("relay_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// The state of one desktop pairing nonce.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct ConnectPairState {
    /// `idle`, `waiting`, `approved`, `denied`, or `expired`.
    pub state: String,
    /// The code the phone displays, while a request waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub code: Option<String>,
    /// The phone's derived client name, while a request waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client: Option<String>,
    /// The request's remaining lifetime.
    pub expires_in: u64,
}

/// One phone's request to connect.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct BrowserConnectStart {
    /// The desktop nonce the scan carried, when it carried one.
    #[serde(default)]
    pub pair: Option<String>,
    /// The Space invitation this client is joining with, when it carried one.
    ///
    /// It rides in this body rather than a URL: an invitation is a way in, and
    /// it never belongs in a link a browser history, proxy, or log can keep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_invite: Option<String>,
    /// The client kind that started the request, when it named one.
    ///
    /// Only `desktop` is honoured; anything else is ignored so a request can
    /// never relabel itself as another product on the approval page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub client_kind: Option<String>,
}

impl std::fmt::Debug for BrowserConnectStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserConnectStart")
            .field("pair", &self.pair)
            .field(
                "space_invite",
                &self.space_invite.as_ref().map(|_| "<redacted>"),
            )
            .field("client_kind", &self.client_kind)
            .finish()
    }
}

/// The answer that starts one browser connection.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct BrowserConnectStarted {
    /// The poll identifier.
    pub device: String,
    /// The normalized code the phone shows.
    pub code: String,
    /// How long the request stays open.
    pub expires_in: u64,
    /// How often the phone should poll, in seconds.
    pub interval: u64,
}

/// What one phone poll answers.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct BrowserConnectPolled {
    /// `pending`, `approved`, or `denied`.
    pub status: String,
    /// The Account that approved, once it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub account: Option<HostAccount>,
}

#[cfg(test)]
mod tests {
    use super::{BrowserConnectStart, DirectPairResponse, DirectRenewGrantResponse};

    #[test]
    fn browser_connect_start_debug_redacts_the_space_invitation() {
        let start = BrowserConnectStart {
            pair: Some("pair-nonce".to_owned()),
            space_invite: Some("invitation-token".to_owned()),
            client_kind: Some("desktop".to_owned()),
        };
        let debug = format!("{start:?}");
        assert!(!debug.contains("invitation-token"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(debug.contains("pair-nonce"), "{debug}");
        assert!(debug.contains("desktop"), "{debug}");
    }

    /// A Space that predates the pairing handle sends no `pair_id`; the
    /// client then reads an empty handle and skips state polling instead of
    /// failing to decode the code it asked for. The wire decode itself is
    /// exercised where a JSON decoder is available, in the deployment's
    /// direct-access tests.
    #[test]
    fn a_direct_pair_response_carries_its_pair_id() {
        let minted = DirectPairResponse {
            code: "neha-connect/1:abc".to_owned(),
            expires_in: 600,
            pair_id: "handle".to_owned(),
        };
        assert_eq!(minted.pair_id, "handle");
        assert_eq!(minted.code, "neha-connect/1:abc");
    }

    #[test]
    fn a_renewed_grant_debug_redacts_the_relay_token() {
        let grant = DirectRenewGrantResponse {
            relay_token: "neha-grant/1:secret".to_owned(),
            expires_at: 42,
        };
        let debug = format!("{grant:?}");
        assert!(!debug.contains("secret"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(debug.contains("42"), "{debug}");
    }

    fn golden_payload(name: &str) -> serde_json::Value {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../neha/fixtures/cross-runtime-parity.json"
        ))
        .expect("cross-runtime parity fixture must be valid JSON");
        serde_json::from_str(
            fixture["json_payloads"][name]
                .as_str()
                .unwrap_or_else(|| panic!("json_payloads.{name} string")),
        )
        .expect("golden payload JSON")
    }

    fn assert_golden_round_trips<T>(name: &str)
    where
        T: serde::Serialize + serde::de::DeserializeOwned,
    {
        let golden = golden_payload(name);
        let typed: T = serde_json::from_value(golden.clone())
            .unwrap_or_else(|error| panic!("{name} does not decode into the Rust DTO: {error}"));
        assert_eq!(
            serde_json::to_value(&typed).expect("serialize DTO"),
            golden,
            "{name} golden drifted from the Rust DTO serialization"
        );
    }

    #[test]
    fn cross_runtime_host_payload_goldens_match_the_wire_dtos() {
        assert_golden_round_trips::<super::DeploymentConfig>("host_config");
        assert_golden_round_trips::<super::SpacesResponse>("host_spaces");
        assert_golden_round_trips::<super::BrowserConnectStarted>("connect_start");
        assert_golden_round_trips::<super::BrowserConnectPolled>("connect_poll");
        assert_golden_round_trips::<crate::SpaceInvitationInfo>("invitation_lookup");
    }
}
