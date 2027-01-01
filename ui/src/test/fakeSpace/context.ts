// The command-handler context: one fake Space instance plus the derived
// helpers and harness controls bound to it, so domain modules never import
// mutable module-level singletons directly.

import type {
  Account,
  AttentionItem,
  BoardView,
  Bot,
  BotListEntry,
  Chat,
  ChatListEntry,
  Computer,
  Group,
  GroupRole,
  IndexEntryView,
  InstalledPlugin,
  Message,
  Model,
  ModelView,
  NotificationScope,
  PageView,
  PluginView,
  Provider,
  ProviderView,
  TaskView,
} from "@/shared/api";
import type { FakeBotCounts, FakeGates } from "./harness";
import type { Emit } from "./helpers";
import type { FakeSpace } from "./state";
import type { VaultDomain } from "./vault";

export interface FakeContext {
  space: FakeSpace;
  account: Account;
  emit: Emit;
  vault: VaultDomain;
  gates: FakeGates;
  botRegistry: Record<string, Bot>;
  botCounts: FakeBotCounts;
  refuseCommand: (code: string, message: string) => Error;
  command: (name: string, args?: unknown) => Promise<unknown>;
  /** Pushes the ephemeral Computer change notice the real Space sends after a save. */
  onComputerChanged: (computer: string) => void;
  botFor: (id: string) => Bot;
  computerFor: (id: string) => Computer;
  canUseBot: (known: Bot) => boolean;
  ownedBots: () => Bot[];
  primaryBotId: () => string | null;
  botView: (known: Bot) => BotListEntry;
  derivedWorkspaceDir: (name: string) => string;
  viewerBot: (known: Bot) => BotListEntry;
  ensureInitialBot: () => void;
  project: (known: Chat) => ChatListEntry;
  providerEntry: (known: Provider) => ProviderView;
  modelEntry: (known: Model) => ModelView;
  recordGroupThread: (group: { id: string }, message: Message) => void;
  readsGroup: (group: Group) => boolean;
  boardRole: (board: BoardView) => GroupRole | null;
  boardFor: (id: string) => BoardView | undefined;
  groupRole: (group: Group) => GroupRole | null;
  fakeAttentionItems: (viewerId: string) => AttentionItem[];
  fakeWaitingCount: (options?: { includeMuted?: boolean }) => number;
  requireGroupPost: (group: Group) => void;
  requireTask: (task: TaskView) => TaskView;
  requireTaskManager: (task: TaskView) => void;
  nextTaskId: () => string;
  nextBoardId: () => string;
  addTaskMessage: (group: { id: string }, text: string, replyTo?: string) => Message;
  taskState: (task: TaskView) => TaskView["state"];
  copyPage: (view: PageView) => PageView;
  sameNotificationScope: (left: NotificationScope, right: NotificationScope) => boolean;
  packageView: (plugin: InstalledPlugin) => PluginView;
  browseEntry: (index: string, name: string) => IndexEntryView | undefined;
  previewFor: (entry: IndexEntryView, index: string) => PluginView;
  nextSkillId: () => string;
  nextServerId: () => string;
  installPreview: (
    entry: IndexEntryView,
    preview: PluginView,
    source: string,
    origin: string,
  ) => InstalledPlugin;
  signInStateOf: (id: string) => "pending" | "finished" | "failed";
}
