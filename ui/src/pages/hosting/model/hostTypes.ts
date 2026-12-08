//! The Host App shapes shared by its API client and dialogs.

import type { ModelPricing, ProviderProtocol } from "@/shared/api";

export interface Config {
  initialized: boolean;
  domain: string;
  origin: string;
  email_verification: boolean;
  account: Account | null;
}

export interface Account {
  id: string;
  email: string;
  email_verified: boolean;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
}

export interface Space {
  id: string;
  owner_account_id: string;
  address: string;
  name: string;
  status: string;
  role?: "owner" | "admin" | "member" | null;
}

export interface AdminAccount extends Account {
  status: string;
}

export interface AdminSpace extends Space {
  owner_email: string;
  deleted_at?: number;
}

export type AdminTab = "invitations" | "accounts" | "spaces" | "models" | "credits";

export interface HostDeploymentConfig {
  managed_models_paused: boolean;
  default_initial_credit_micro_usd: number;
  default_model_id: string | null;
  updated_at: number;
}

export interface AdminCatalogVendor {
  id: string;
  name: string;
  protocol: ProviderProtocol | null;
  base_url: string | null;
  model_count: number;
  priced_model_count: number;
}

export interface AdminProviderView {
  id: string;
  name: string;
  protocol: string;
  base_url: string;
  vendor: string | null;
  enabled: boolean;
  created_at: number;
  updated_at: number;
  model_count: number;
  published_count: number;
}

export interface AdminModelView {
  id: string;
  provider_id: string;
  provider_name: string;
  name: string;
  display_name: string | null;
  context_limit: number;
  max_output: number;
  reads_images: boolean;
  tools: boolean;
  pricing: ModelPricing | null;
  published: boolean;
  is_default: boolean;
  created_at: number;
  updated_at: number;
}

export interface AdminSpaceCreditRow {
  space_id: string;
  space_name: string;
  space_address: string;
  space_status: string;
  owner_email: string;
  granted_micro_usd: number;
  spent_micro_usd: number;
  remaining_micro_usd: number;
  suspended: boolean;
  updated_at: number;
}

export interface AdminCreditsOverview {
  config: HostDeploymentConfig;
  total_granted_micro_usd: number;
  total_spent_micro_usd: number;
  active_remaining_exposure_micro_usd: number;
  deleted_frozen_remaining_micro_usd: number;
  spaces: AdminSpaceCreditRow[];
}

export interface HostSpaceCreditGrant {
  id: string;
  space_id: string;
  kind: string;
  amount_micro_usd: number;
  note: string | null;
  created_by: string | null;
  created_at: number;
}

export interface AdminSpaceCreditDetail {
  space: AdminSpaceCreditRow;
  grants: HostSpaceCreditGrant[];
}

export interface AdminAddProviderInput {
  name?: string;
  vendor?: string;
  protocol?: ProviderProtocol;
  base_url?: string;
  api_key: string;
  discover?: boolean;
  models?: { name: string }[];
}

export interface AdminUpdateModelInput {
  pricing?: ModelPricing;
  published?: boolean;
  is_default?: boolean;
}

export interface SpaceMember {
  account_id: string;
  email: string;
  display_name: string;
  role: string;
  joined_at: number;
}

export interface Invitation {
  id: string;
  quota: number;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  used_by: string | null;
  expires?: boolean;
  // A Hosted Space's directory lists every invitation with its state; a Local
  // Space keeps only the pending ones, so the field stays absent there.
  status?: "pending" | "used" | "expired" | "revoked";
}

export interface CreatedInvitation {
  url: string;
  invitation: Invitation;
}

export interface SpaceInvitation {
  id: string;
  space_id: string;
  created_by: string;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  used_by: string | null;
  revoked_at: number | null;
}

export interface CreatedSpaceInvitation {
  url: string;
  invitation: SpaceInvitation;
}

export interface SpaceInvitationSummary {
  id: string;
  created_by: string;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  revoked_at: number | null;
  status: "pending" | "used" | "expired" | "revoked";
}
