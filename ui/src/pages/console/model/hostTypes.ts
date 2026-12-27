//! The Console shapes shared by its API client and dialogs.
//!
//! Every wire shape comes from `@/generated/host`, which `just wire-types`
//! regenerates from the Control Plane's Rust DTOs. This module only names the
//! Console's aliases and the one tab type that never crosses the wire.

import type {
  AccountBillingOverview,
  AccountSpaceUsageRow,
  AccountUsageSummary,
  AdminAccountCreditDetail,
  AdminAccountCreditRow,
  AdminAccountUsageRow,
  AdminAccountView,
  AdminAddProviderRequest,
  AdminCatalogVendor,
  AdminCreditsOverview,
  AdminModelDeclaration,
  AdminModelView,
  AdminPreviewModelView,
  AdminPreviewProviderRequest,
  AdminProviderView,
  AdminSpaceView,
  AdminSystemView,
  AdminTestProviderDraftRequest,
  AdminUpdateModelRequest,
  AdminUpdateProviderRequest,
  AdminUsageSummary,
  AdminWebSearchKeyRequest,
  AdminWebSearchUpdate,
  HostAccountCreditGrant,
  HostDeploymentConfig,
  HostInvitation,
  MailTestResponse,
  ReceivedSpaceInvitationAccepted,
  ReceivedSpaceInvitationView,
  SpaceView,
  CreatedInvitation as WireCreatedInvitation,
  ReceivedSpaceInvitationsResponse as WireReceivedSpaceInvitationsResponse,
} from "@/generated/host";
import type { DeploymentConfig, HostAccount } from "@/shared/api";

export type Config = DeploymentConfig;

export type Account = HostAccount;

export type Space = SpaceView;

export type AdminAccount = AdminAccountView;

export type AdminSpace = AdminSpaceView;

export type AdminTab =
  "invitations" | "access" | "accounts" | "spaces" | "models" | "plugins" | "credits" | "system";

// The Control Plane's Console capability shapes come from `@/generated/host`,
// which `just wire-types` generates from the Rust DTOs. An N-1 Control Plane
// may send none; ConsoleApp derives the same shape from the topology it does
// send.
export type {
  ConsoleAccountCapability,
  ConsoleAdminCapabilities,
  ConsoleBillingCapability,
  ConsoleCapabilities,
  ConsoleInvitationsCapability,
  ConsoleSection,
  ConsoleSpacesCapability,
} from "@/generated/host";

// The received-invitation inbox the Control Plane serves under
// `/api/host/space-invitations/received`. The wire shapes and their aliases
// come from `@/generated/host`; only the Console's names stay local.
export type ReceivedSpaceInvitation = ReceivedSpaceInvitationView;

export type ReceivedSpaceInvitationsResponse = WireReceivedSpaceInvitationsResponse;

export type AcceptedSpaceInvitationResponse = ReceivedSpaceInvitationAccepted;

export type {
  AcceptInvitationResponse,
  AdminAccountsResponse,
  AdminCatalogResponse,
  AdminMcpOAuthClientInput,
  AdminMcpOAuthClientView,
  AdminModelsResponse,
  AdminModelUpdatedResponse,
  AdminPluginBuiltinView,
  AdminPluginIndex,
  AdminPluginSettings,
  AdminPluginSettingsView,
  AdminPreviewModelsResponse,
  AdminProviderCreatedResponse,
  AdminProviderRefreshedResponse,
  AdminProvidersResponse,
  AdminProviderTestResponse,
  AdminProviderUpdatedResponse,
  AdminSpacesResponse,
  BillingConfigResponse,
  CreatedSpaceResponse,
  InvitationsResponse,
  SpacesResponse,
  UrlResponse,
} from "@/generated/host";
export type {
  AccountBillingOverview,
  AccountSpaceUsageRow,
  AccountUsageSummary,
  AdminAccountCreditDetail,
  AdminAccountCreditRow,
  AdminAccountUsageRow,
  AdminCatalogVendor,
  AdminCreditsOverview,
  AdminModelView,
  AdminProviderView,
  AdminSystemView,
  AdminUsageSummary,
  HostAccountCreditGrant,
  HostDeploymentConfig,
  HostInvitation,
  MailTestResponse,
};

export type AdminAddProviderInput = AdminAddProviderRequest;

export type AdminUpdateProviderInput = AdminUpdateProviderRequest;

export type AdminTestProviderDraftInput = AdminTestProviderDraftRequest;

export type AdminAddModelInput = AdminModelDeclaration;

export type AdminPreviewProviderInput = AdminPreviewProviderRequest;

export type AdminPreviewModel = AdminPreviewModelView;

export type AdminUpdateModelInput = AdminUpdateModelRequest;

export type AdminWebSearchUpdateInput = AdminWebSearchUpdate;

export type AdminWebSearchKeyInput = AdminWebSearchKeyRequest;

export type Invitation = HostInvitation;

export type CreatedInvitation = WireCreatedInvitation;
