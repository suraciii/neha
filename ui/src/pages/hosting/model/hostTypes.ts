//! The Host App shapes shared by its API client and dialogs.
//!
//! Every wire shape comes from `@/generated/host`, which `just wire-types`
//! regenerates from the Control Plane's Rust DTOs. This module only names the
//! Host App's aliases and the one tab type that never crosses the wire.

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
  AdminUpdateModelRequest,
  AdminUsageSummary,
  HostDeploymentConfig,
  HostInvitation,
  HostSpaceCreditGrant,
  SpaceView,
  CreatedInvitation as WireCreatedInvitation,
} from "@/generated/host";
import type { DeploymentConfig, HostAccount } from "@/shared/api";

export type Config = DeploymentConfig;

export type Account = HostAccount;

export type Space = SpaceView;

export type AdminAccount = AdminAccountView;

export type AdminSpace = AdminSpaceView;

export type AdminTab = "invitations" | "accounts" | "spaces" | "models" | "credits";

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
  AdminUsageSummary,
  HostDeploymentConfig,
  HostInvitation,
  HostSpaceCreditGrant,
};

export type AdminAddProviderInput = AdminAddProviderRequest;

export type AdminPreviewProviderInput = AdminPreviewProviderRequest;

export type AdminPreviewModel = AdminPreviewModelView;

export type AdminUpdateModelInput = AdminUpdateModelRequest;

export type Invitation = HostInvitation;

export type CreatedInvitation = WireCreatedInvitation;
