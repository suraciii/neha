//! The Host App shapes shared by its API client and dialogs.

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

export type AdminTab = "invitations" | "accounts" | "spaces";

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
