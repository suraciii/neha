//! The Host App shapes shared by its API client and dialogs.

import type {
  DeploymentConfig,
  HostAccount,
  ModelPricing,
  ProviderProtocol,
  Usage,
  UsageKindFilter,
  UsagePeriod,
} from "@/shared/api";

export type Config = DeploymentConfig;

export type Account = HostAccount;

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
  hosted_compute_rate_micro_usd_per_hour: number;
  hosted_compute_paused: boolean;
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
  compute_spent_micro_usd: number;
  compute_seconds: number;
  remaining_micro_usd: number;
  suspended: boolean;
  updated_at: number;
}

export interface AdminCreditsOverview {
  config: HostDeploymentConfig;
  total_granted_micro_usd: number;
  total_spent_micro_usd: number;
  total_compute_spent_micro_usd: number;
  total_compute_seconds: number;
  active_remaining_exposure_micro_usd: number;
  deleted_frozen_remaining_micro_usd: number;
  /** Whether this Deployment has the multi-Space Control Plane billing policy. */
  compute_supported: boolean;
  spaces: AdminSpaceCreditRow[];
}

//! The Operator's Deployment-wide hosted usage read (`GET /api/host/admin/usage`).

export interface AdminUsagePoint {
  day: string;
  cost_micro_usd: number;
  compute_cost_micro_usd: number;
  compute_seconds: number;
  tokens: number;
  calls: number;
}

export interface AdminSpaceUsageRow {
  space_id: string;
  space_name: string;
  space_address: string;
  calls: number;
  usage: Usage;
  cost_micro_usd: number;
  compute_cost_micro_usd: number;
  compute_seconds: number;
  remaining_micro_usd: number;
}

export interface AdminComputerUsageRow {
  space_id: string;
  computer_id: string;
  sessions: number;
  seconds: number;
  cost_micro_usd: number;
}

export interface AdminModelUsageRow {
  provider_id: string;
  provider_name: string;
  model_name: string;
  calls: number;
  usage: Usage;
  cost_micro_usd: number;
  cache_savings_micro_usd: number;
}

export interface AdminUsageSummary {
  period: UsagePeriod;
  /** The usage families the Host aggregated; absent on a Host before this field. */
  kind?: UsageKindFilter;
  total_cost_micro_usd: number;
  model_cost_micro_usd: number;
  compute_cost_micro_usd: number;
  compute_seconds: number;
  compute_sessions: number;
  cache_savings_micro_usd: number;
  active_remaining_exposure_micro_usd: number;
  usage: Usage;
  calls: number;
  daily: AdminUsagePoint[];
  by_space: AdminSpaceUsageRow[];
  by_computer: AdminComputerUsageRow[];
  by_model: AdminModelUsageRow[];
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
  selected_models?: string[];
}

export interface AdminPreviewProviderInput {
  base_url?: string;
  protocol?: ProviderProtocol;
  api_key?: string;
  vendor?: string;
}

export interface AdminPreviewModel {
  name: string;
  display_name: string | null;
  context_limit: number | null;
  max_output: number | null;
  reads_images: boolean;
  tools: boolean;
  pricing: ModelPricing | null;
}

export interface AdminUpdateModelInput {
  context_limit?: number;
  max_output?: number;
  reads_images?: boolean;
  tools?: boolean;
  pricing?: ModelPricing | null;
  published?: boolean;
  is_default?: boolean;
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
