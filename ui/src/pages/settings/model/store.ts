// The settings page's state: the catalog, the Vault, the people, and the
// management reads and writes.

import type {
  CatalogStatus,
  CatalogVendor,
  Invitation,
  Session,
  User,
  VaultEntry,
} from "@/shared/api";

/** Whether this Space runs managed Desktops, and how many it allows. */
export interface DesktopCapability {
  desktops: boolean;
  limit: number;
  used: number;
  space_limit: number;
  space_used: number;
  always_on: boolean;
}

/** One Hosted Computer as the Space Owner or an Admin sees it. */
export interface AdminComputer {
  id: string;
  owner: string;
  owner_name: string;
  name: string;
  space: boolean;
  online: boolean;
  screen: boolean;
  asleep: boolean;
  starting: boolean;
  bots: { id: string; name: string }[];
}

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
  // Whether a User who joins receives My Bot. Every User reads it; only the
  // Space Owner or an Admin changes it.
  welcomeBot: boolean;
  // Whether this Space runs managed Desktops and how many the caller may hold.
  computersCapability: DesktopCapability;
  // Every Hosted Computer, for the Space Owner or an Admin.
  adminComputers: AdminComputer[];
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
    welcomeBot: true,
    computersCapability: {
      desktops: false,
      limit: 0,
      used: 0,
      space_limit: 0,
      space_used: 0,
      always_on: false,
    },
    adminComputers: [],
    sessions: [],
    managing: false,
    manageError: null,
  };
}
