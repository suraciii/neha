// The capabilities the record fold runs against. State stays in its owner;
// the host only hands the fold the accessors and commands it needs, exactly
// as the runtime exposes them.
import type { Setter, StoreSetter } from "solid-js";
import type { ApprovalMode, Commands, InFlightMode, RecordEvent } from "@/shared/api";
import type { WorkPlanStore } from "@/shared/lib/chat";
import type { AttentionRuntime } from "./attentionRuntime";
import type { Automation } from "./automationRuntime";
import type { BackgroundProjection } from "./backgroundProjection";
import type { BotActions } from "./botActions";
import type { BotPage } from "./botPage";
import type { ComputerInventory } from "./computerInventory";
import type { ControlRuntime } from "./controlRuntime";
import type { ConversationCache } from "./conversationCache";
import type { DesktopNotifications } from "./desktopNotifications";
import type { GroupEventHost } from "./groupEvents";
import type { GroupRuntime } from "./groupRuntime";
import type { RefreshScheduler } from "./refreshScheduler";
import type { LiveRetention } from "./retention";
import type { RunActivityRuntime } from "./runActivity";
import type { RunRegistry } from "./runRegistry";
import type { RunRuntime } from "./runRuntime";
import type { ChatView, RecordPort } from "./runtime";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { RunUsage } from "./runUsage";
import type { AttentionIdentities, ChatState, SpacePolicyState } from "./store";
import type { ThreadCache } from "./threadCache";
import type { VaultRefreshResult, VaultRuntime } from "./vaultRuntime";

export interface RecordHost {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown; busy?: boolean }): void;
  updateSettings(patch: {
    inFlightMode?: InFlightMode;
    approvalMode?: ApprovalMode;
    vaultStatus?: "loading" | Exclude<VaultRefreshResult, "superseded">;
    allowPersonalProviders?: boolean;
    automationsPaused?: boolean;
  }): void;
  // Applies the fields a live Space policy change named to the Chat's own
  // policy state, independent of a read or a default Model change.
  updateSpacePolicy(patch: Partial<SpacePolicyState>): void;
  accountId(): string | null;
  activeId(): string | null;
  activeThreadId?(): string | null;
  pageBotId(): string | null;
  view(): ChatView;
  settingsOpen(): boolean;
  searchOpen(): boolean;
  isMobile(): boolean;
  readsConversation(chat: string): boolean;
  isGroupStreamVisible?(): boolean;
  isSoloOwnerContainer?(conversation: string): boolean;
  isBoardConversation(conversation: string): boolean;
  isGroupConversation(id: string): boolean;
  botOfChat(chat: string): string | null;
  record(): RecordPort;
  groupEvents: GroupEventHost;

  notifications: { applyEvent(event: RecordEvent): boolean };
  registry: RunRegistry;
  retention: LiveRetention;
  // The snapshots of inactive Conversations the record patches and invalidates.
  cache?: ConversationCache;
  // The snapshots of Group Threads, Group workspace lists, and Board Task Threads.
  threadCache?: ThreadCache;
  // Moves the Computer change generation so cached Computer snapshots drop.
  noteComputerChanged?(): void;
  run: RunRuntime;
  runUsage: RunUsage;
  // The persistent work-progress store, keyed by `(chat, thread?)`.
  workPlans: WorkPlanStore;
  scheduler: RefreshScheduler;
  takeover: ControlRuntime;
  vault: VaultRuntime;
  attention: AttentionRuntime;
  background: BackgroundProjection;
  groups: GroupRuntime;
  computers: ComputerInventory;
  bots: BotActions;
  botPage: BotPage;
  automation: Automation;
  activity: RunActivityRuntime;
  desktop: DesktopNotifications;
  // Remembers that a Run was refused because its Computer's desktop was
  // locked, so the Chat can offer one-click continue after it unlocks.
  noteDesktopRefusal?(run: string, computer: string): void;

  forgetGroup(group: string): void;
  rememberAnswerable(kind: keyof AttentionIdentities, id: string, conversation: string): void;
  forgetAnswerable(kind: keyof AttentionIdentities, id: string | null): void;
  rememberPendingUnknownUnread(chat: string): void;
  onLiveMessageRead?(conversation: string, seq: string): void;
  participatesInThread?(conversation: string, thread: string): boolean;
  noteParticipatedThread?(conversation: string, thread: string): void;
  hasCompleteParticipatedThreads?(): boolean;
  scheduleReadStateRefresh?(): void;
  resumeScreenWait(run: string): void;
  setPageEvents: Setter<number>;
  setBoardEvents: Setter<number>;
  setLibraryEvents: Setter<number>;
  setPeopleEvents: Setter<number>;
  setComputerEvents: Setter<number>;
  setRuleEvents: Setter<number>;
  setFileEvents: Setter<number>;
  setBoardContentEvents: Setter<number>;
  setProviderEvents: Setter<number>;
  setVaultEvents: Setter<number>;
  setTaskEvents: Setter<number>;
  setRunEvents?: Setter<number>;
  // Re-reads the approval preferences after another client changed the
  // Space's review Model.
  refreshApprovalPreferences(): void;
  // Re-reads feature flags after a live Labs toggle or role change.
  refreshFeatureFlags(): void;
}
