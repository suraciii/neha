//! The Console shapes shared by its API client and dialogs.
//!
//! Every wire shape comes from `@/generated/host`, which `just wire-types`
//! regenerates from the Control Plane's Rust DTOs. This module only names the
//! Console's aliases and the one tab type that never crosses the wire.

import type {
  AdminAccountView,
  AdminAddProviderRequest,
  AdminCatalogVendor,
  AdminCreditsOverview,
  AdminModelView,
  AdminPreviewModelView,
  AdminPreviewProviderRequest,
  AdminProviderView,
  AdminSpaceCreditDetail,
  AdminSpaceCreditRow,
  AdminSpaceView,
  AdminSystemView,
  AdminUpdateModelRequest,
  AdminUsageSummary,
  HostDeploymentConfig,
  HostInvitation,
  HostSpaceCreditGrant,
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
  | "invitations"
  | "access"
  | "accounts"
  | "spaces"
  | "models"
  | "credits"
  | "system";

// The Control Plane's Console capability shape. `just wire-types` generates the
// same fields from the Rust DTOs; this mirror lets the Console read them while
// an N-1 Control Plane sends none.
export type ConsoleSection = "spaces" | "invitations" | "account" | "admin";

export interface ConsoleSpacesCapability {
  visible: boolean;
  can_create: boolean;
}

export interface ConsoleInvitationsCapability {
  received: boolean;
  can_join_by_link: boolean;
  pending_count: number;
}

export interface ConsoleAccountCapability {
  credentials: boolean;
  email: boolean;
  external_identities: boolean;
  sessions: boolean;
  devices: boolean;
}

export interface ConsoleAdminCapabilities {
  accounts: boolean;
  admission: boolean;
  account_invitations: boolean;
  spaces: boolean;
  models: boolean;
  credits: boolean;
  hosted_compute: boolean;
  system: boolean;
}

export interface ConsoleCapabilities {
  default_section: ConsoleSection;
  spaces: ConsoleSpacesCapability;
  invitations: ConsoleInvitationsCapability;
  account: ConsoleAccountCapability;
  administration?: ConsoleAdminCapabilities | null;
}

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
  AdminModelsResponse,
  AdminModelUpdatedResponse,
  AdminPreviewModelsResponse,
  AdminProviderCreatedResponse,
  AdminProvidersResponse,
  AdminSpacesResponse,
  BillingConfigResponse,
  InvitationsResponse,
  SpacesResponse,
  UrlResponse,
} from "@/generated/host";
export type {
  AdminCatalogVendor,
  AdminCreditsOverview,
  AdminModelView,
  AdminProviderView,
  AdminSpaceCreditDetail,
  AdminSpaceCreditRow,
  AdminSystemView,
  AdminUsageSummary,
  HostDeploymentConfig,
  HostInvitation,
  HostSpaceCreditGrant,
  MailTestResponse,
};

export type AdminAddProviderInput = AdminAddProviderRequest;

export type AdminPreviewProviderInput = AdminPreviewProviderRequest;

export type AdminPreviewModel = AdminPreviewModelView;

export type AdminUpdateModelInput = AdminUpdateModelRequest;

export type Invitation = HostInvitation;

export type CreatedInvitation = WireCreatedInvitation;
