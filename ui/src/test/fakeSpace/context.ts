// The command-handler context: the shared `space` singleton plus the derived
// helpers bound to it, so a domain module reads the same names the original
// switch did without importing mutable module state directly.

import type {
  Account,
  BoardView,
  Bot,
  BotListEntry,
  Chat,
  ChatListEntry,
  Computer,
  Group,
  GroupRole,
  IndexEntryView,
  InstalledPackage,
  Message,
  Model,
  ModelView,
  NotificationScope,
  PackageView,
  PageView,
  Provider,
  ProviderView,
  TaskView,
} from "@/shared/api";
import type { Emit } from "./helpers";
import type { FakeSpace } from "./state";

export interface FakeContext {
  space: FakeSpace;
  account: Account;
  emit: Emit;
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
  fakeWaitingCount: () => number;
  requireGroupPost: (group: Group) => void;
  requireTask: (task: TaskView) => TaskView;
  requireTaskManager: (task: TaskView) => void;
  nextTaskId: () => string;
  nextBoardId: () => string;
  addTaskMessage: (group: { id: string }, text: string, replyTo?: string) => Message;
  taskState: (task: TaskView) => TaskView["state"];
  copyPage: (view: PageView) => PageView;
  sameNotificationScope: (left: NotificationScope, right: NotificationScope) => boolean;
  packageView: (plugin: InstalledPackage) => PackageView;
  browseEntry: (index: string, name: string) => IndexEntryView | undefined;
  previewFor: (entry: IndexEntryView, index: string) => PackageView;
  nextSkillId: () => string;
  nextServerId: () => string;
  installPreview: (
    entry: IndexEntryView,
    preview: PackageView,
    source: string,
    origin: string,
  ) => InstalledPackage;
  signInStateOf: (id: string) => "pending" | "finished" | "failed";
}
