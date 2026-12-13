// The settings page's state: the catalog, the Vault, the people, and the
// management reads and writes.

import type {
  ApprovalMode,
  CatalogStatus,
  CatalogVendor,
  ComputerCapability,
  DeploymentConfig,
  InFlightMode,
  QuotaStatusResult,
  Session,
  SpaceInvitation,
  SpaceMember,
  SpaceQuotaGetResult,
  ThinkingLevel,
  UsagePeriod,
  UsageSummaryResult,
  User,
  VaultEntry,
} from "@/shared/api";
import type { UsageKind } from "@/shared/lib/usage";

/** Whether this Space runs managed Desktops, and how many it allows. */
export type DesktopCapability = ComputerCapability;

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
  start_failed?: boolean;
  bots: { id: string; name: string }[];
}

export type SettingsReadStatus = "idle" | "loading" | "ready" | "error";
export type SessionsStatus = SettingsReadStatus;

export interface SettingsState {
  // The Control Plane's capabilities are the only source for deployment mode.
  deployment: DeploymentConfig | null;
  yourSpacesUrl: string | null;
  accountUrl: string | null;
  // The Settings surface: every vendor the catalog knows, the cache state, and
  // the Vault entries the signed-in User holds.
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  vault: VaultEntry[];
  // The People section: every User who signed in, and the invitations that still
  // admit a User. A Member reads the Users and no invitations.
  members: SpaceMember[];
  users: User[];
  invitations: SpaceInvitation[];
  // Whether a User receives the initial Bot. Every User reads it; only the
  // Space Owner or an Admin changes it.
  welcomeBot: boolean;
  // Whether an Admin paused all Standing Work for every User in this Space.
  standingWorkPaused: boolean;
  // Whether the Space allows Members to configure Personal Providers.
  allowPersonalProviders: boolean;
  // The level a Bot that follows the Space default runs at, as the Space
  // resolved it. Absent until the policy read answers.
  defaultThinking: ThinkingLevel | null;
  // The default Model the last Provider connect recorded, when it recorded
  // one. Null means the connect kept the existing default.
  lastProviderDefault: string | null;
  // Usage & quota reads owned by the Settings dialog.
  usagePeriod: UsagePeriod;
  // Which usage families the personal Usage read aggregates.
  myUsageKind: UsageKind;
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
  // How often the signed-in User's Bots ask before acting.
  approvalMode: ApprovalMode;
  // Whether the Space has a usable review model; null when an older Space did
  // not report it, so the dialog never shows a misleading warning.
  autoReviewAvailable: boolean | null;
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
}

export function emptySettingsState(): SettingsState {
  return {
    deployment: null,
    yourSpacesUrl: null,
    accountUrl: null,
    vendors: [],
    catalog: null,
    vault: [],
    members: [],
    users: [],
    invitations: [],
    welcomeBot: true,
    standingWorkPaused: false,
    allowPersonalProviders: true,
    defaultThinking: null,
    lastProviderDefault: null,
    usagePeriod: "month",
    myUsageKind: "all",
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
    approvalMode: "standard",
    autoReviewAvailable: null,
    computersCapability: {
      desktops: false,
      limit: 0,
      used: 0,
      space_limit: 0,
      space_used: 0,
      always_on: false,
      compute_supported: false,
      compute_rate_micro_usd_per_hour: 0,
      compute_paused: false,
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
  };
}
