//! External wire contracts for the Control Plane's HTTP surface (`/api/host/*`),
//! admission policy, passkey views, and Deployment billing/provider management.
//!
//! This crate carries only zero-I/O data shapes shared between the Control
//! Plane, CLI/clients, and the TypeScript wire generator (`neha-wire`).

pub mod credits;
pub mod endpoints;
pub mod error;
pub mod plugins;
pub mod providers;
pub mod routes;
pub mod store;

use neha::id::Id;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use credits::{
    AccountBillingOverview, AccountSpaceUsageRow, AccountUsageSummary, AdminAccountCreditDetail,
    AdminAccountCreditRow, AdminAccountUsageRow, AdminBillingConfigPatch, AdminComputerUsageRow,
    AdminCreditAdjustmentResponse, AdminCreditBalanceView, AdminCreditsOverview, AdminDailyUsage,
    AdminModelUsageRow, AdminSpaceUsageRow, AdminUsageSummary,
};
pub use error::HostErrorCode;
pub use plugins::{
    AdminMcpOAuthClientInput, AdminMcpOAuthClientView, AdminPluginBuiltinView, AdminPluginIndex,
    AdminPluginSettings, AdminPluginSettingsView,
};
pub use providers::{
    AdminAddProviderRequest, AdminCatalogVendor, AdminModelDeclaration, AdminModelView,
    AdminPreviewModelView, AdminPreviewProviderRequest, AdminProviderTestResponse,
    AdminProviderView, AdminTestProviderDraftRequest, AdminUpdateModelRequest,
    AdminUpdateProviderRequest, AdminWebSearchKeyRequest, AdminWebSearchTestResponse,
    AdminWebSearchUpdate,
};
pub use routes::{
    AcceptInvitationResponse, AcceptReceivedSpaceInvitationRequest, AdminAccountView,
    AdminAccountsResponse, AdminCatalogResponse, AdminModelUpdatedResponse, AdminModelsResponse,
    AdminPreviewModelsResponse, AdminProviderCreatedResponse, AdminProviderRefreshedResponse,
    AdminProviderUpdatedResponse, AdminProvidersResponse, AdminSpaceView, AdminSpacesResponse,
    AdminSystemView, AuthenticatorSetup, BillingConfigResponse, BrowserConnectPolled,
    BrowserConnectStart, BrowserConnectStarted, ConnectPairResponse, ConnectPairState,
    ConsoleAccountCapability, ConsoleAdminCapabilities, ConsoleBillingCapability,
    ConsoleCapabilities, ConsoleInvitationsCapability, ConsoleSection, ConsoleSpacesCapability,
    CreatedInvitation, CreatedSpaceResponse, DeploymentConfig, DeviceApprovalResponse,
    EmailChangeResponse, EnterDestination, EnterSpaceRequest, ExternalProviderView, HostMe,
    IdentitiesResponse, ImportedSpace, InvitationsResponse, LinkedIdentityResponse,
    LinkedIdentityView, MailTestResponse, ReceivedSpaceInvitationAccepted,
    ReceivedSpaceInvitationView, ReceivedSpaceInvitationsResponse, SessionView,
    SpaceInvitationComplete, SpaceView, SpacesResponse, UrlResponse,
};
pub use store::{
    HostAccount, HostAccountCreditGrant, HostDeploymentConfig, HostIdentity, HostInvitation,
    HostSpace, HostSpaceInvitation, HostSpaceInvitationSummary, SpaceInvitationKind,
    SpaceInvitationStatus, SpaceStatus,
};

/// Who may register a new Account on a Deployment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum RegistrationMode {
    /// Accounts are admitted only through invitations.
    #[default]
    InviteOnly,
    /// Anyone may create an Account without an invitation.
    Open,
}

impl RegistrationMode {
    /// Parses a registration mode from its wire or configuration spelling.
    pub fn parse(value: &str) -> Result<Self, &'static str> {
        match value.trim().to_ascii_lowercase().as_str() {
            "invite_only" | "invite-only" => Ok(Self::InviteOnly),
            "open" => Ok(Self::Open),
            _ => Err("NEHA_REGISTRATION_MODE must be \"invite_only\" or \"open\""),
        }
    }

    /// Returns the canonical wire spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InviteOnly => "invite_only",
            Self::Open => "open",
        }
    }
}

/// One passkey as the client lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "camelCase")]
pub struct PasskeyView {
    /// The credential's identifier, as the browser spells it.
    pub id: String,
    /// When the account added it.
    pub created_at: i64,
    /// The name the User gave it, or none for an unnamed credential.
    pub name: Option<String>,
    /// Whether this credential signed the current session in.
    pub current_session: bool,
    /// How many live sessions this credential signed in, including the current
    /// one when it belongs to this credential.
    pub session_count: u32,
}

/// The public facts a Space invitation reveals before it is accepted.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceInvitationInfo {
    /// The Space's readable name.
    pub space_name: String,
    /// The Space's subdomain prefix.
    pub space_address: String,
    /// The Space's canonical origin URL, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_url: Option<String>,
    /// The inviting Owner's display name.
    pub inviter: String,
    /// The role the invitation grants.
    pub role: String,
    /// The kind of container the invitation lands its recipient in, when the
    /// target still exists and is readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub landing_kind: Option<String>,
    /// The container the invitation lands its recipient in, when the target
    /// still exists and is readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub landing_id: Option<Id>,
    /// The readable title of the landing target, when it still exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub landing_title: Option<String>,
}

/// Resolved Deployment admission settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdmissionSettings {
    /// Whether new Accounts require an invitation (`invite_only`) or may self-register (`open`).
    pub registration_mode: RegistrationMode,
    /// Space quota granted to self-registered Accounts (`0` in single-Space Deployments).
    pub default_space_quota: u32,
}
