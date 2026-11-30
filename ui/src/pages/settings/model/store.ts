// The settings page's state: the catalog, the Vault, the people, and the
// management reads and writes.

import type {
  CatalogStatus,
  CatalogVendor,
  Invitation,
  Session,
  User,
  VaultEntry,
} from "@/shared/api/wire";

export interface SettingsState {
  // The Settings surface: every vendor the catalog knows, the cache state, and
  // the Vault entries the signed-in User holds.
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  vault: VaultEntry[];
  // The People section: every User who signed in, and the one invitation that
  // still admits a User. A Member reads the Users and no invitation.
  users: User[];
  invitation: Invitation | null;
  // The Account section: the clients signed in as this User.
  sessions: Session[];
  // A management read or write is in flight.
  managing: boolean;
  // What the last failed management command said.
  manageError: unknown | null;
}

export function emptySettingsState(): SettingsState {
  return {
    vendors: [],
    catalog: null,
    vault: [],
    users: [],
    invitation: null,
    sessions: [],
    managing: false,
    manageError: null,
  };
}
