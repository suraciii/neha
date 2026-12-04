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
}

export interface SpaceMember {
  account_id: string;
  email: string;
  display_name: string;
  role: string;
  joined_at: number;
}
