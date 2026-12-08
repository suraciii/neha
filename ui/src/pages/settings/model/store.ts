// The settings page's state: the catalog, the Vault, the people, and the
// management reads and writes.

import type {
  CatalogStatus,
  CatalogVendor,
  InFlightMode,
  Invitation,
  QuotaStatusResult,
  Session,
  SpaceQuotaGetResult,
  UsagePeriod,
  UsageSummaryResult,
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

export type SettingsReadStatus = "idle" | "loading" | "ready" | "error";
export type SessionsStatus = SettingsReadStatus;

/** One Member as a Hosted Space's Settings directory answers. */
export interface DirectoryMember {
  /** The User id this Space's Record and commands use. */
  local_user_id: string;
  display_name: string;
  email: string | null;
  username: string | null;
  role: "owner" | "admin" | "member";
  is_owner: boolean;
  /** Whether the Account is a Deployment Operator, who may reset an Authenticator. */
  is_operator: boolean;
  has_authenticator: boolean;
}

/** What removing one Member takes with them. */
export interface DepartureImpact {
  owned_bots: number;
  shared_bots: number;
  affected_other_standing_work: number;
  shared_pages_to_archive: number;
  private_pages_deleted: number;
  groups_needing_successor: number;
}

/**
 * The one-time answer a Settings invitation create gives. A Local Space
 * answers a secret its client turns into a link; a Hosted Space answers the
 * root-origin link itself.
 */
// A pending invitation as the client shows it. A Hosted Space's directory also
// lists revoked/used/expired rows with their state; a Local Space keeps only
// pending ones, so the field stays absent there.
export type SpaceInvitation = Invitation & {
  status?: "pending" | "used" | "expired" | "revoked";
};

export interface CreatedInvitationAnswer {
  invitation: Invitation;
  secret?: string;
  url?: string | null;
}

export interface SettingsState {
  // Whether this Space belongs to a hosted deployment, and the root where the
  // Account manages its Spaces. Null means the deployment read has not landed.
  hosted: boolean | null;
  yourSpacesUrl: string | null;
  // The Settings surface: every vendor the catalog knows, the cache state, and
  // the Vault entries the signed-in User holds.
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  vault: VaultEntry[];
  // The People section: every User who signed in, and the invitations that still
  // admit a User. A Member reads the Users and no invitations.
  users: User[];
  // A Hosted Space's directory Members carry the sign-in identity, Operator
  // flag, and Authenticator state its Record's User list cannot. A Local Space
  // leaves this empty and reads `users`.
  directoryMembers: DirectoryMember[];
  invitations: SpaceInvitation[];
  // Whether a User receives the initial Bot. Every User reads it; only the
  // Space Owner or an Admin changes it.
  welcomeBot: boolean;
  // Whether an Admin paused all Standing Work for every User in this Space.
  standingWorkPaused: boolean;
  // Whether the Space allows Members to configure Personal Providers.
  allowPersonalProviders: boolean;
  // Usage & quota reads owned by the Settings dialog.
  usagePeriod: UsagePeriod;
  myUsage: UsageSummaryResult | null;
  myUsageStatus: SettingsReadStatus;
  spaceUsagePeriod: UsagePeriod;
  spaceUsage: UsageSummaryResult | null;
  spaceUsageStatus: SettingsReadStatus;
  spaceQuota: SpaceQuotaGetResult | null;
  spaceQuotaStatus: SettingsReadStatus;
  quotaStatus: QuotaStatusResult | null;
  // Whether a read has supplied the Space's actual policy values. The initial
  // booleans are placeholders and must not be shown as confirmed state.
  spaceSettingsLoaded: boolean;
  // How the signed-in User's Messages behave while a Bot's Run works.
  inFlightMode: InFlightMode;
  // Whether this Space runs managed Desktops and how many the caller may hold.
  computersCapability: DesktopCapability;
  // Every Hosted Computer, for the Space Owner or an Admin.
  adminComputers: AdminComputer[];
  // Each read owns its status so an empty answer is distinct from a read that
  // has not landed or failed. A failed retry keeps the last successful data.
  computersStatus: SettingsReadStatus;
  adminComputersStatus: SettingsReadStatus;
  catalogLoadStatus: SettingsReadStatus;
  usersStatus: SettingsReadStatus;
  providersStatus: SettingsReadStatus;
  policiesStatus: SettingsReadStatus;
  invitationsStatus: SettingsReadStatus;
  vaultStatus: SettingsReadStatus;
  // The Account section: the clients signed in as this User.
  sessions: Session[];
  sessionsStatus: SessionsStatus;
  // A management read or write is in flight.
  managing: boolean;
  // What the last failed management command said.
  manageError: unknown | null;
  // A removal whose Space cleanup the directory is finishing in the background.
  managePending: boolean;
}

export function emptySettingsState(): SettingsState {
  return {
    hosted: null,
    yourSpacesUrl: null,
    vendors: [],
    catalog: null,
    vault: [],
    users: [],
    directoryMembers: [],
    invitations: [],
    welcomeBot: true,
    standingWorkPaused: false,
    allowPersonalProviders: true,
    usagePeriod: "month",
    myUsage: null,
    myUsageStatus: "idle",
    spaceUsagePeriod: "month",
    spaceUsage: null,
    spaceUsageStatus: "idle",
    spaceQuota: null,
    spaceQuotaStatus: "idle",
    quotaStatus: null,
    spaceSettingsLoaded: false,
    inFlightMode: "steer",
    computersCapability: {
      desktops: false,
      limit: 0,
      used: 0,
      space_limit: 0,
      space_used: 0,
      always_on: false,
    },
    adminComputers: [],
    computersStatus: "idle",
    adminComputersStatus: "idle",
    catalogLoadStatus: "idle",
    usersStatus: "idle",
    providersStatus: "idle",
    policiesStatus: "idle",
    invitationsStatus: "idle",
    vaultStatus: "idle",
    sessions: [],
    sessionsStatus: "idle",
    managing: false,
    manageError: null,
    managePending: false,
  };
}
