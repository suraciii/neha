//! The Host App shapes shared by its API client and dialogs.

import type { DeploymentConfig, HostAccount } from "@/shared/api";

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

export type AdminTab = "invitations" | "accounts" | "spaces";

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
