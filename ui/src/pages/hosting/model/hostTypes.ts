//! The Host App shapes shared by its API client and dialogs.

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
