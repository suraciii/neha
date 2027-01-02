// The Bot details panel's ports. The app shell assembles these from its stores,
// the route, and the Chat runtime; the panel reads every changing value through
// an accessor (or the standing store proxy), so a copied value would freeze.
// Stable callbacks and the command transport stay plain values.
import type { Accessor } from "solid-js";
import type {
  Account,
  AccountCreditSummary,
  BoardView,
  Bot,
  BotAccess,
  BotPicture,
  BotTemplateStatusResult,
  CatalogVendor,
  ChatStatus,
  Commands,
  Computer,
  InstalledPlugin,
  McpServer,
  MemoryList,
  Model,
  NotificationScope,
  Provider,
  ResponseMode,
  Rule,
  RunActivity,
  RunListItem,
  Skill,
  ThinkingLevel,
  User,
  VoiceConfig,
} from "@/shared/api";
import type { WriteOutcome } from "@/shared/lib/errors";
import type { ActiveWorkFocus } from "../../model/activeWork";
import type { AutomationState } from "../../model/automation";
import type { MemorySave } from "../../model/botPage";
import type { Draft } from "../../model/botPanel";
import type { BotPanelEntry, BotPanelIntent } from "../../model/panels";

// The Bot the page edits and the reads that describe it: its Home Computer, the
// catalogs its Tools and Rules pages show, its Memory and Automation standing,
// and the live Chat status beside the page.
export interface BotPanelBotPort {
  bot: Accessor<Bot | null>;
  computer: Accessor<Computer | null>;
  computers: Accessor<Computer[]>;
  rules: Accessor<Rule[]>;
  memories: Accessor<MemoryList>;
  users: Accessor<User[]>;
  skills: Accessor<Skill[]>;
  mcps: Accessor<McpServer[]>;
  packages: Accessor<InstalledPlugin[] | undefined>;
  computeSupported: Accessor<boolean | undefined>;
  standing: Accessor<AutomationState>;
  status: Accessor<ChatStatus>;
  activity: Accessor<RunActivity | null>;
  busy: Accessor<boolean>;
  error: Accessor<string | null>;
  voiceConfig: Accessor<VoiceConfig | null | undefined>;
  groupIds: Accessor<string[]>;
  inGroup: Accessor<boolean | undefined>;
  vaultEvents: Accessor<number | undefined>;
}

// The Space around the Bot: the signed-in Account, the catalogs a Model chooser
// or a template link reads, and the shell's deployment flags.
export interface BotPanelWorkspacePort {
  account: Accessor<Account>;
  soloLocal: Accessor<boolean | undefined>;
  mobile: Accessor<boolean | undefined>;
  boards: Accessor<BoardView[]>;
  commands: Commands;
  models: Accessor<Model[]>;
  providers: Accessor<Provider[]>;
  deploymentCredit: Accessor<AccountCreditSummary | null | undefined>;
  billingUrl: Accessor<string | null | undefined>;
  allowPersonalProviders: Accessor<boolean | undefined>;
  vendors: Accessor<CatalogVendor[] | undefined>;
  publicPagesEnabled: Accessor<boolean | undefined>;
  tempChatEnabled: Accessor<boolean | undefined>;
  templateLink: Accessor<BotTemplateStatusResult | null>;
  channelsEnabled: Accessor<boolean | undefined>;
  settingsOpen: Accessor<boolean | undefined>;
  runEvents?: Accessor<number>;
  connectionUncertain?: Accessor<boolean>;
  current?: Accessor<ActiveWorkFocus | null>;
}

// The writes the page performs. The Chat runtime satisfies this port
// structurally, so the shell hands its runtime over without wrapper callbacks.
export interface BotPanelActionsPort {
  renameBot(name: string): Promise<boolean>;
  saveBotDescription(text: string): Promise<boolean>;
  saveBotInstructions(text: string): Promise<boolean>;
  saveBotPicture(picture: BotPicture): Promise<boolean>;
  // The Bot access editor; a refusal keeps its reason for the inline sharing
  // error instead of surfacing on the shell's management banner.
  updateBotAccess(
    access: BotAccess,
    options?: { surfaceError?: boolean },
  ): WriteOutcome | Promise<WriteOutcome>;
  setResponseMode(mode: ResponseMode): Promise<boolean>;
  // Absent where the shell cannot toggle Tools, so the page shows the Bot's
  // tools read-only instead of switches that would do nothing.
  setBotTools?: (serverIds: string[], skillIds: string[], enabled: boolean) => Promise<boolean>;
  // The owner configures or clears the Bot's own static MCP credential.
  setBotMcpCredential?: (server: string, credential: string) => Promise<boolean>;
  clearBotMcpCredential?: (server: string) => Promise<boolean>;
  saveBotModel(model: string | null, thinking: ThinkingLevel | null): Promise<boolean>;
  grantFolder(path: string): void | Promise<void>;
  dropGrant(path: string): void | Promise<void>;
  grantReadFolder(path: string): void | Promise<void>;
  dropReadGrant(path: string): void | Promise<void>;
  setFullAccess(on: boolean): void | Promise<void>;
  moveBotTo(computer: string): void | Promise<void>;
  resetWorkspace(): void | Promise<void>;
  removeRules(rules: string[]): unknown;
  saveMemory(write: MemorySave): Promise<boolean>;
  removeMemory(memory: string): void | Promise<void>;
  loadAutomations(bot: string): void | Promise<void>;
}

// How the page leaves or opens another surface: the entry a deep link names,
// the shell's close and delete, the Plugins/Settings/Computers links, and the
// Run details overlay.
export interface BotPanelNavPort {
  initialTab: Accessor<BotPanelEntry | "share" | undefined>;
  intent: Accessor<{ bot: string; kind: BotPanelIntent } | null>;
  onIntentHandled?: () => void;
  onClose: () => void;
  managePlugins: (tab?: "discover" | "added") => void;
  requestDelete: (bot: Bot) => void;
  shareAsTemplate?: (bot: Bot) => void;
  templateLinkChanged?: (bot: string) => unknown;
  openChannels?: () => void;
  openModelsSettings?: () => void;
  openPersonalModelsSettings?: () => void;
  openComputerSettings?: (computer: string) => void;
  openAutomations?: () => void;
  openApprovals?: () => void;
  openComputers?: () => void;
  openRun?: (run: string, trigger: HTMLElement) => void;
  openActiveRun?: (run: RunListItem) => void;
  openConcurrencySettings?: () => void;
}

// The 3-method notifications port: whether one scope is muted or busy, and the
// write that changes its mute.
export interface BotPanelNotificationsPort {
  muted: (scope: NotificationScope) => boolean;
  busy: (scope: NotificationScope) => boolean;
  change: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
}

// One section of the Bot page: the settings home and the detail pages it opens.
export type BotPanelSection =
  "info" | "memory" | "share" | "computer" | "tools" | "activity" | "rules" | "automations";

// The page shell's state that the settings home shares with it: the draft the
// Computer and Rules pages also edit, the inline-save gate that keeps a click
// from overtaking a blur, the open editors the profile request controls, and
// the navigation/dialog hooks.
export interface BotInfoHomePort {
  draft: Accessor<Draft>;
  isOwner: Accessor<boolean>;
  editingBusy: Accessor<boolean>;
  externalBusy: Accessor<boolean>;
  afterSave: (move: () => void) => void;
  saveInline: (save: () => Promise<boolean>) => void;
  pickModel: (model: string) => Promise<boolean>;
  pickThinking: (thinking: string) => Promise<void>;
  identityOpen: Accessor<boolean>;
  setIdentityOpen: (open: boolean) => void;
  instructionsOpen: Accessor<boolean>;
  setInstructionsOpen: (open: boolean) => void;
  advanced: Accessor<boolean>;
  setAdvanced: (open: boolean) => void;
  openSection: (next: BotPanelSection) => void;
  openShare: () => void;
  openPicture: () => void;
  // The focusable panel root to fall back to when an inline action removes its
  // own trigger (the page section carries tabindex=-1).
  panelFallback: () => HTMLElement | undefined;
  channelRowVisible: Accessor<boolean>;
  channelRowText: Accessor<string>;
}

export interface BotPanelPorts {
  bot: BotPanelBotPort;
  workspace: BotPanelWorkspacePort;
  actions: BotPanelActionsPort;
  nav: BotPanelNavPort;
  notifications: BotPanelNotificationsPort;
}
