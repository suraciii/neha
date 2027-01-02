// Shared harness and fixtures for ChatView unit tests.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { type Accessor, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, expect, vi } from "vitest";
import type {
  Account,
  Approval,
  AttentionEntry,
  BoardTaskOutcome,
  Bot,
  BotActiveRunsResult,
  CatalogVendor,
  Chat,
  ChatStatus,
  Commands,
  Computer,
  FileSummary,
  Group,
  Message,
  Model,
  Provider,
  QuestionView,
  UnreadThreadSummary,
  User,
  VaultRequest,
} from "@/shared/api";
import { clearQuotaDismissals, clearStoredDrafts } from "@/shared/lib/browser";
import type { AttentionSheetTarget } from "@/shared/lib/domain";
import { EntityRefProvider, type EntityRefResolver } from "@/shared/ui/Markdown";
import type { VoiceSessionCallbacks } from "@/shared/voice";
import { botUsageOf, fileOf } from "@/test/builders";
import type { ChatLocateRequest } from "../model/libraryOrigin";
import type { ConversationLoadState } from "../model/store";
import type { BackgroundWorkItem } from "../model/workStop";
import ChatView from "./ChatView";
import { type ChatFlatProps, chatPortsFromFlat } from "./chat/chatPorts.testkit";

export const desktopBridge = {
  retryLocalComputer: vi.fn(async () => ({ ok: true })),
  localComputerStatus: undefined as
    | undefined
    | (() => Promise<{
        paired: boolean;
        online: boolean;
        phase: string;
        message?: string | null;
      }>),
  listeners: new Set<(state: { phase: string; message?: string | null }) => void>(),
  exposeLocalState: true,
  subscribeLocalComputerState: (
    callback: (state: { phase: string; message?: string | null }) => void,
  ) => {
    desktopBridge.listeners.add(callback);
    return () => desktopBridge.listeners.delete(callback);
  },
  emitLocalComputerState: (state: { phase: string; message?: string | null }) => {
    for (const listener of [...desktopBridge.listeners]) listener(state);
  },
};

export function installLocalSpaceBridge() {
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    get: () => ({
      openSpaces: () => {},
      isLocalSpace: true,
      retryLocalComputer: desktopBridge.retryLocalComputer,
      ...(desktopBridge.localComputerStatus
        ? { localComputerStatus: desktopBridge.localComputerStatus }
        : {}),
      ...(desktopBridge.exposeLocalState
        ? { onLocalComputerState: desktopBridge.subscribeLocalComputerState }
        : {}),
    }),
  });
}

export const account: Account = {
  id: "u1",
  display_name: "Mira",
  is_admin: true,
  role: "owner",
};

export const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  skills: [],
  mcps: [],
};

export const computer: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  working_dir: "/work",
  name: "Studio Laptop",
  sharing: "exclusive",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: false,
  supports_cwd: false,
  path_style: "posix",
};

// The Chat's Page Cards read through the command transport. This view's tests
// show no Page Card, so the transport answers no content; the header's
// background-process read still expects a promise it can settle.
export const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;

// One Message the record holds. The author names the turn's owner and `acting`
// names the User a Bot worked for.
export function message(
  text: string,
  author: "user" | "bot",
  at: string,
  id: string,
  acting: string | null = null,
): Message {
  return {
    id,
    chat: "h1",
    author: { kind: author, id: author === "bot" ? "b1" : "u1" },
    acting,
    text,
    file: null,
    at,
    seq: id,
    run: null,
  };
}

export function docMessage(
  id: string,
  seq: string,
  fileIds: string[],
  overrides: Partial<Message> = {},
): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at: "2026-01-01T00:01:00.000Z",
    seq,
    run: "r1",
    file: fileIds[0] ?? null,
    files: fileIds,
    ...overrides,
  };
}

export function fileMap(ids: string[], name = "doc"): Record<string, FileSummary> {
  return Object.fromEntries(
    ids.map((id, index) => [
      id,
      fileOf({
        id,
        chat: "h1",
        name: `${name}-${index + 1}.pdf`,
        media_type: "application/pdf",
        author: { kind: "bot", id: "b1" },
      }),
    ]),
  );
}

export function testGroup(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
    status: "idle",
    active_runs: [],
  };
}

export function threadCommands() {
  const command = vi.fn(async (name: string) => {
    if (name === "conversation_read") return { messages: [], has_more: false };
    if (name === "group_threads_list" || name === "task_list") return [];
    return {};
  });
  return { command } as unknown as Commands;
}

// The first action of a Bot on the User's own Computer.
export const firstUse: Approval = {
  approval: "a1",
  run: "r1",
  bot: "b1",
  chat: "h1",
  action: "act1",
  step: 1,
  tool: "shell",
  summary: "printf hi > a.txt",
  reason: "first_use_local",
  rule: null,
};

export const secondUse: Approval = {
  ...firstUse,
  approval: "a2",
  action: "act2",
  tool: "write_file",
  summary: "write_file: notes.txt",
  reason: "rule",
};

export const modelProviders: Provider[] = [
  {
    id: "p1",
    protocol: "openai_responses",
    base_url: "https://api.openai.com/v1",
    vendor: "openai",
  },
];

export function chatModel(id: string, display: string, isDefault = false): Model {
  return {
    id,
    name: id,
    display_name: display,
    provider: "p1",
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: true,
    tools: true,
    thinking: {
      levels: [
        { level: "off", api: null },
        { level: "low", api: "low" },
        { level: "medium", api: "medium" },
        { level: "high", api: "high" },
      ],
    },
    thinking_levels: [],
    is_default: isDefault,
  };
}

export const modelChoices: Model[] = [chatModel("m1", "GPT-5", true), chatModel("m2", "GPT-4o")];

export interface Overrides {
  conversationId?: string | Accessor<string>;
  conversationLoadState?: ConversationLoadState | Accessor<ConversationLoadState>;
  conversationLoaded?: boolean | Accessor<boolean>;
  conversationRevalidating?: boolean | Accessor<boolean>;
  conversationAuxSettled?: boolean | Accessor<boolean>;
  conversationRefreshFailed?: boolean | Accessor<boolean>;
  conversationRefreshRetrying?: boolean | Accessor<boolean>;
  onRetryConversationRefresh?: () => Promise<void>;
  mobile?: boolean;
  focus?: string | null | Accessor<string | null>;
  onFocused?: () => void;
  account?: Account;
  bot?: Bot | Accessor<Bot | null>;
  models?: Model[] | Accessor<Model[] | undefined>;
  providers?: Provider[] | Accessor<Provider[]>;
  allowPersonalProviders?:
    | ChatViewProps["allowPersonalProviders"]
    | Accessor<ChatViewProps["allowPersonalProviders"]>;
  vendors?: CatalogVendor[];
  onBotModel?: ChatViewProps["onBotModel"];
  onRetryConversation?: () => void;
  onOpenModelsSettings?: ChatViewProps["onOpenModelsSettings"];
  onOpenPersonalModelsSettings?: ChatViewProps["onOpenPersonalModelsSettings"];
  computers?: ChatViewProps["computers"];
  onOpenBotComputerSettings?: ChatViewProps["onOpenBotComputerSettings"];
  onOpenComputers?: ChatViewProps["onOpenComputers"];
  chat?: Chat | null;
  group?: Group | Accessor<Group>;
  groups?: Group[];
  users?: User[];
  bots?: Bot[];
  threadRequest?: ChatViewProps["threadRequest"] | Accessor<ChatViewProps["threadRequest"]>;
  onClearThreadRequest?: ChatViewProps["onClearThreadRequest"];
  taskEvents?: number | Accessor<number>;
  onGroupAction?: ChatViewProps["onGroupAction"];
  computer?: Computer | null | Accessor<Computer | null>;
  localComputerId?: string | null;
  messages?: Message[] | Accessor<Message[]>;
  unreadThreads?: Record<string, UnreadThreadSummary>;
  participatedThreadIds?: string[] | Accessor<string[]>;
  threadDrafts?: Record<string, string>;
  approvals?: Approval[] | Accessor<Approval[]>;
  groupApprovals?: ChatFlatProps["groupApprovals"];
  approvalSeqs?: Record<string, string>;
  credentialSeqs?: Record<string, string>;
  status?: ChatStatus | Accessor<ChatStatus>;
  inFlightMode?: "steer" | "queue";
  busy?: boolean;
  canStop?: boolean;
  background?: readonly BackgroundWorkItem[];
  canStopWork?: boolean;
  workStopping?: boolean;
  workStopError?: "failed" | "partial" | null;
  onStopWork?: () => void;
  onRetryWorkStop?: () => void;
  stopping?: boolean;
  screenOpen?: boolean;
  onStop?: () => void;
  queue?: ChatViewProps["queue"];
  queuedOnly?: boolean;
  connectionUncertain?: boolean;
  activeWork?: BotActiveRunsResult | null;
  runEvents?: number;
  onOpenActiveWork?: ChatViewProps["onOpenActiveWork"];
  activity?: ChatViewProps["activity"] | Accessor<ChatViewProps["activity"]>;
  activities?: ChatViewProps["activities"];
  onOpenRun?: ChatViewProps["onOpenRun"];
  onOpenGroupBoard?: (group: string) => Promise<string | null> | string | null;
  onRefreshConversation?: ChatViewProps["onRefreshConversation"];
  onBot?: () => void;
  onBotSettings?: () => void;
  onSend?: ChatViewProps["onSend"];
  onDecide?: ChatViewProps["onDecide"];
  credentials?: VaultRequest[];
  questions?: Record<string, QuestionView> | Accessor<Record<string, QuestionView>>;
  runOriginOf?: (run: string) => string | undefined;
  isSubagentRun?: (run: string) => boolean;
  attentionEntries?: AttentionEntry[];
  onDecideQuestion?: ChatViewProps["onDecideQuestion"];
  onSaveCredential?: ChatViewProps["onSaveCredential"];
  onGrantCredential?: ChatViewProps["onGrantCredential"];
  onDeclineCredential?: ChatViewProps["onDeclineCredential"];
  onAllowAll?: ChatViewProps["onAllowAll"];
  error?: string | null;
  billingUrl?: string | null;
  readFailed?: boolean;
  syncError?: boolean;
  onRetryWorkspace?: () => void;
  onReloadApp?: () => Promise<boolean>;
  onRecheckWorkspace?: ChatViewProps["onRecheckWorkspace"];
  onRefreshComputers?: () => Promise<void> | void;
  commands?: Commands;
  featureFlags?: ChatViewProps["featureFlags"];
  files?: Record<string, FileSummary>;
  focusMessage?: string | null | Accessor<string | null>;
  locate?: ChatLocateRequest | null | Accessor<ChatLocateRequest | null>;
  onLocateHandled?: (request: number) => void;
  sidebarOpen?: boolean;
  retiring?: boolean;
  skippedTemplatePlugins?: readonly string[];
  entityResolver?: EntityRefResolver;
  quote?: ChatViewProps["quote"] | Accessor<ChatViewProps["quote"]>;
  quoteRevision?: ChatViewProps["quoteRevision"] | Accessor<ChatViewProps["quoteRevision"]>;
  onQuote?: ChatViewProps["onQuote"];
  onReadQuoteSource?: ChatViewProps["onReadQuoteSource"];
  onCreatedBot?: ChatViewProps["onCreatedBot"];
  openReadSeq?: ChatViewProps["openReadSeq"];
  digest?: ChatFlatProps["digest"] | Accessor<ChatFlatProps["digest"]>;
  digestInteractive?: boolean | Accessor<boolean>;
  onDigestToggle?: () => void;
  onDigestDismiss?: () => void;
  onDigestShown?: (fingerprint: string) => void;
  onDigestOpenWaiting?: (target?: AttentionSheetTarget) => void;
  onDigestOpenOutcome?: (outcome: BoardTaskOutcome) => void;
}

export type ChatViewProps = ChatFlatProps;

// The page owns the draft and its edit count; the view only reads them and
// writes them back, so the test stands in for the page.
export function view(overrides: Overrides = {}) {
  const [draft, setDraft] = createSignal("");
  const [edits, setEdits] = createSignal(0);
  const onSend: ChatViewProps["onSend"] = overrides.onSend ?? (async () => "sent");
  // A test that names no Model list stands in for a ready Space with the
  // usual choices; only a case that passes `models` on purpose (undefined
  // while loading, or an empty list) exercises that state.
  const modelsValue = () =>
    "models" in overrides
      ? typeof overrides.models === "function"
        ? overrides.models()
        : overrides.models
      : modelChoices;
  const providersValue = () =>
    "providers" in overrides
      ? typeof overrides.providers === "function"
        ? overrides.providers()
        : overrides.providers
      : modelProviders;
  const base = {
    conversationId: "h1",
    conversationLoaded: true,
    mobile: overrides.mobile,
    account: overrides.account ?? account,
    users: overrides.users ?? [],
    vendors: overrides.vendors,
    onBotModel: overrides.onBotModel,
    onRetryConversation: overrides.onRetryConversation,
    onOpenModelsSettings: overrides.onOpenModelsSettings,
    onOpenPersonalModelsSettings: overrides.onOpenPersonalModelsSettings,
    computers: overrides.computers,
    onOpenBotComputerSettings: overrides.onOpenBotComputerSettings,
    onOpenComputers: overrides.onOpenComputers,
    commands: overrides.commands ?? commands,
    featureFlags: overrides.featureFlags,
    pageEvents: 0,
    skippedTemplatePlugins: overrides.skippedTemplatePlugins,
    chat: overrides.chat ?? null,
    bots: overrides.bots,
    computer:
      overrides.computer === undefined
        ? computer
        : typeof overrides.computer === "function"
          ? overrides.computer()
          : overrides.computer,
    localComputerId: overrides.localComputerId,
    messages: [],
    unreadThreads: overrides.unreadThreads,
    files: overrides.files ?? {},
    approvals: overrides.approvals ?? [],
    groupApprovals: overrides.groupApprovals ?? [],
    attentionEntries: overrides.attentionEntries ?? [],
    approvalSeqs: overrides.approvalSeqs ?? {},
    credentialSeqs: overrides.credentialSeqs ?? {},
    credentials: overrides.credentials ?? [],
    decidingQuestion: null,
    answering: null,
    runOriginOf: overrides.runOriginOf,
    isSubagentRun: overrides.isSubagentRun,
    onSaveCredential: overrides.onSaveCredential ?? (() => undefined),
    onGrantCredential: overrides.onGrantCredential ?? (() => undefined),
    onDeclineCredential: overrides.onDeclineCredential ?? (() => undefined),
    submitting: false,
    status: overrides.status ?? ("idle" as ChatStatus),
    inFlightMode: overrides.inFlightMode ?? ("steer" as const),
    queue: overrides.queue ?? null,
    queuedOnly: overrides.queuedOnly ?? false,
    connectionUncertain: overrides.connectionUncertain,
    busy: overrides.busy ?? false,
    canStop: overrides.canStop ?? false,
    background: overrides.background,
    canStopWork: overrides.canStopWork ?? false,
    workStopping: overrides.workStopping ?? false,
    workStopError: overrides.workStopError ?? null,
    onStopWork: overrides.onStopWork,
    onRetryWorkStop: overrides.onRetryWorkStop,
    stopping: overrides.stopping ?? false,
    onStop: overrides.onStop ?? (() => undefined),
    activeWork: overrides.activeWork ?? null,
    runEvents: overrides.runEvents ?? 0,
    onOpenActiveWork: overrides.onOpenActiveWork,
    activity: null,
    activities: overrides.activities,
    onOpenRun: overrides.onOpenRun,
    onOpenGroupBoard: overrides.onOpenGroupBoard,
    onRefreshConversation: overrides.onRefreshConversation,
    stopped: null,
    focus: null,
    focusMessage: null,
    locate: null,
    onLocateHandled: overrides.onLocateHandled,
    sidebarOpen: overrides.sidebarOpen,
    retiring: overrides.retiring,
    onFocused: overrides.onFocused ?? (() => undefined),
    deciding: null,
    error: overrides.error ?? null,
    billingUrl: overrides.billingUrl,
    readFailed: overrides.readFailed ?? false,
    onRetryWorkspace: overrides.onRetryWorkspace,
    syncError: overrides.syncError,
    onReloadApp: overrides.onReloadApp,
    onRecheckWorkspace: overrides.onRecheckWorkspace,
    onRefreshComputers: overrides.onRefreshComputers,
    onDecide: overrides.onDecide ?? (() => undefined),
    onDecideQuestion: overrides.onDecideQuestion ?? (() => undefined),
    onAllowAll: overrides.onAllowAll ?? (() => undefined),
    onBack: () => undefined,
    onBot: overrides.onBot ?? (() => undefined),
    onBotSettings: overrides.onBotSettings,
    screenOpen: overrides.screenOpen ?? false,
    onScreenToggle: () => undefined,
    waiting: null,
    waitingRun: null,
    claim: false,
    onClaimed: () => undefined,
    controlRequestPending: false,
    onControlRequest: () => undefined,
  };
  const flat = {
    ...base,
    get conversationId() {
      return typeof overrides.conversationId === "function"
        ? overrides.conversationId()
        : (overrides.conversationId ?? "h1");
    },
    get activity() {
      return typeof overrides.activity === "function"
        ? overrides.activity()
        : (overrides.activity ?? null);
    },
    get digest() {
      return typeof overrides.digest === "function"
        ? overrides.digest()
        : (overrides.digest ?? null);
    },
    get digestInteractive() {
      return typeof overrides.digestInteractive === "function"
        ? overrides.digestInteractive()
        : (overrides.digestInteractive ?? true);
    },
    onDigestToggle: overrides.onDigestToggle,
    onDigestDismiss: overrides.onDigestDismiss,
    onDigestShown: overrides.onDigestShown,
    onDigestOpenWaiting: overrides.onDigestOpenWaiting,
    onDigestOpenOutcome: overrides.onDigestOpenOutcome,
    get bot() {
      return typeof overrides.bot === "function" ? overrides.bot() : (overrides.bot ?? bot);
    },
    get models() {
      return modelsValue();
    },
    get providers() {
      return providersValue();
    },
    get allowPersonalProviders() {
      return typeof overrides.allowPersonalProviders === "function"
        ? overrides.allowPersonalProviders()
        : overrides.allowPersonalProviders;
    },
    get group() {
      return typeof overrides.group === "function" ? overrides.group() : (overrides.group ?? null);
    },
    get groups() {
      return overrides.groups;
    },
    get threadRequest() {
      return typeof overrides.threadRequest === "function"
        ? overrides.threadRequest()
        : overrides.threadRequest;
    },
    onClearThreadRequest: overrides.onClearThreadRequest,
    get taskEvents() {
      return typeof overrides.taskEvents === "function"
        ? overrides.taskEvents()
        : overrides.taskEvents;
    },
    get conversationLoadState() {
      return typeof overrides.conversationLoadState === "function"
        ? overrides.conversationLoadState()
        : overrides.conversationLoadState;
    },
    get conversationLoaded() {
      return typeof overrides.conversationLoaded === "function"
        ? overrides.conversationLoaded()
        : (overrides.conversationLoaded ?? true);
    },
    get conversationRevalidating() {
      return typeof overrides.conversationRevalidating === "function"
        ? overrides.conversationRevalidating()
        : (overrides.conversationRevalidating ?? false);
    },
    get conversationAuxSettled() {
      return typeof overrides.conversationAuxSettled === "function"
        ? overrides.conversationAuxSettled()
        : overrides.conversationAuxSettled;
    },
    get conversationRefreshFailed() {
      return typeof overrides.conversationRefreshFailed === "function"
        ? overrides.conversationRefreshFailed()
        : (overrides.conversationRefreshFailed ?? false);
    },
    get conversationRefreshRetrying() {
      return typeof overrides.conversationRefreshRetrying === "function"
        ? overrides.conversationRefreshRetrying()
        : overrides.conversationRefreshRetrying;
    },
    onRetryConversationRefresh: overrides.onRetryConversationRefresh,
    get messages() {
      return typeof overrides.messages === "function"
        ? overrides.messages()
        : (overrides.messages ?? []);
    },
    get approvals() {
      return typeof overrides.approvals === "function"
        ? overrides.approvals()
        : (overrides.approvals ?? []);
    },
    get status() {
      return typeof overrides.status === "function"
        ? overrides.status()
        : (overrides.status ?? "idle");
    },
    get focus() {
      return typeof overrides.focus === "function" ? overrides.focus() : (overrides.focus ?? null);
    },
    get focusMessage() {
      return typeof overrides.focusMessage === "function"
        ? overrides.focusMessage()
        : (overrides.focusMessage ?? null);
    },
    get questions() {
      return typeof overrides.questions === "function"
        ? overrides.questions()
        : (overrides.questions ?? {});
    },
    get locate() {
      return typeof overrides.locate === "function"
        ? overrides.locate()
        : (overrides.locate ?? null);
    },
    get draft() {
      return draft();
    },
    get edits() {
      return edits();
    },
    onDraft: (text: string) => setDraft(text),
    onEdit: (text: string) => {
      setEdits((count) => count + 1);
      setDraft(text);
    },
    onSend,
    onGroupAction: overrides.onGroupAction,
    get threadDrafts() {
      return overrides.threadDrafts;
    },
    get participatedThreadIds() {
      return typeof overrides.participatedThreadIds === "function"
        ? overrides.participatedThreadIds()
        : overrides.participatedThreadIds;
    },
    get quote() {
      return typeof overrides.quote === "function" ? overrides.quote() : overrides.quote;
    },
    get quoteRevision() {
      return typeof overrides.quoteRevision === "function"
        ? overrides.quoteRevision()
        : overrides.quoteRevision;
    },
    onQuote: overrides.onQuote,
    onReadQuoteSource: overrides.onReadQuoteSource,
    onCreatedBot: overrides.onCreatedBot,
    openReadSeq: overrides.openReadSeq,
  };
  const viewNode = () => <ChatView {...chatPortsFromFlat(flat)} />;
  const resolver = overrides.entityResolver;
  if (resolver !== undefined) {
    return render(() => <EntityRefProvider value={resolver}>{viewNode()}</EntityRefProvider>);
  }
  const Harness = () => viewNode();
  return render(() => <Harness />);
}

export function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

export function texts(container: HTMLElement, selector: string): string[] {
  return [...container.querySelectorAll(selector)].map((node) => node.textContent ?? "");
}

export function useChatViewHooks() {
  beforeEach(() => {
    installLocalSpaceBridge();
  });

  afterEach(() => {
    cleanup();
    Reflect.deleteProperty(window, "nehaDesktop");
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    desktopBridge.retryLocalComputer.mockClear();
    desktopBridge.localComputerStatus = undefined;
    desktopBridge.exposeLocalState = true;
    desktopBridge.listeners.clear();
    // The Group view preference outlives a mount; a test that picks Canvas must
    // not open the next test's Chat on it.
    localStorage.clear();
    sessionStorage.clear();
    clearStoredDrafts();
    clearQuotaDismissals();
  });
}
