import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { type Accessor, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Approval,
  AttentionEntry,
  Bot,
  CatalogVendor,
  Chat,
  ChatStatus,
  CommandResultMap,
  Commands,
  Computer,
  FileSummary,
  Group,
  Message,
  MessageRoute,
  Model,
  Provider,
  QuestionView,
  RunActivity,
  TaskView,
  ThinkingLevel,
  ThreadSummary,
  UnreadThreadSummary,
  User,
  VaultRequest,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { BackgroundProcessItem } from "@/shared/lib/computers";
import { timeOfDay } from "@/shared/lib/format";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import type { VoiceSessionCallbacks } from "@/shared/voice";
import { stubMatchMedia } from "@/test/browserEnv";
import { botUsageOf, fileOf, pageOf } from "@/test/builders";
import { installStreamLayout, mockScrollIntoView, type StreamLayout } from "@/test/readingLayout";
import { requestGroupView } from "../model/groupView";
import type { ChatLocateRequest } from "../model/libraryOrigin";
import { clearPageOpenRequest, pageOpenRequest, requestPageOpen } from "../model/pageOpen";
import ChatView from "./ChatView";
import { type ChatFlatProps, chatPortsFromFlat } from "./chat/chatPorts.testkit";

const voiceMocks = vi.hoisted(() => ({ openVoiceSession: vi.fn() }));

vi.mock("@/shared/voice", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/voice")>();
  return { ...actual, openVoiceSession: voiceMocks.openVoiceSession };
});

const desktopBridge = {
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

function installLocalSpaceBridge() {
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

const account: Account = {
  id: "u1",
  display_name: "Mira",
  is_admin: true,
  role: "owner",
};

const bot: Bot = {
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

const computer: Computer = {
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
const commands = { command: vi.fn(async () => ({})) } as unknown as Commands;

// One Message the record holds. The author names the turn's owner and `acting`
// names the User a Bot worked for.
function message(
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

function docMessage(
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

function fileMap(ids: string[], name = "doc"): Record<string, FileSummary> {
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

function testGroup(): Group {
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

function threadCommands() {
  const command = vi.fn(async (name: string) => {
    if (name === "conversation_read") return { messages: [], has_more: false };
    if (name === "group_threads_list" || name === "task_list") return [];
    return {};
  });
  return { command } as unknown as Commands;
}

// The first action of a Bot on the User's own Computer.
const firstUse: Approval = {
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

const secondUse: Approval = {
  ...firstUse,
  approval: "a2",
  action: "act2",
  tool: "write_file",
  summary: "write_file: notes.txt",
  reason: "rule",
};

const modelProviders: Provider[] = [
  {
    id: "p1",
    protocol: "openai_responses",
    base_url: "https://api.openai.com/v1",
    vendor: "openai",
  },
];

function chatModel(id: string, display: string, isDefault = false): Model {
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

const modelChoices: Model[] = [chatModel("m1", "GPT-5", true), chatModel("m2", "GPT-4o")];

interface Overrides {
  conversationId?: string;
  conversationLoaded?: boolean | Accessor<boolean>;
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
  onOpenModelsSettings?: ChatViewProps["onOpenModelsSettings"];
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
  approvals?: Approval[] | Accessor<Approval[]>;
  groupApprovals?: ChatFlatProps["groupApprovals"];
  approvalSeqs?: Record<string, string>;
  credentialSeqs?: Record<string, string>;
  status?: ChatStatus | Accessor<ChatStatus>;
  inFlightMode?: "steer" | "queue";
  busy?: boolean;
  canStop?: boolean;
  stopping?: boolean;
  screenOpen?: boolean;
  onStop?: () => void;
  activity?: ChatViewProps["activity"];
  activities?: ChatViewProps["activities"];
  onOpenRun?: ChatViewProps["onOpenRun"];
  onRefreshConversation?: ChatViewProps["onRefreshConversation"];
  onBot?: () => void;
  onBotSettings?: () => void;
  onSend?: ChatViewProps["onSend"];
  onDecide?: ChatViewProps["onDecide"];
  credentials?: VaultRequest[];
  questions?: Record<string, QuestionView> | Accessor<Record<string, QuestionView>>;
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
}

type ChatViewProps = ChatFlatProps;

// The page owns the draft and its edit count; the view only reads them and
// writes them back, so the test stands in for the page.
function view(overrides: Overrides = {}) {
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
    conversationId: overrides.conversationId ?? "h1",
    conversationLoaded: true,
    mobile: overrides.mobile,
    account: overrides.account ?? account,
    users: overrides.users ?? [],
    vendors: overrides.vendors,
    onBotModel: overrides.onBotModel,
    onOpenModelsSettings: overrides.onOpenModelsSettings,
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
    onSaveCredential: overrides.onSaveCredential ?? (() => undefined),
    onGrantCredential: overrides.onGrantCredential ?? (() => undefined),
    onDeclineCredential: overrides.onDeclineCredential ?? (() => undefined),
    submitting: false,
    status: overrides.status ?? ("idle" as ChatStatus),
    inFlightMode: overrides.inFlightMode ?? ("steer" as const),
    queue: null,
    busy: overrides.busy ?? false,
    canStop: overrides.canStop ?? false,
    stopping: overrides.stopping ?? false,
    onStop: overrides.onStop ?? (() => undefined),
    activity: overrides.activity ?? null,
    activities: overrides.activities,
    onOpenRun: overrides.onOpenRun,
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
    get conversationLoaded() {
      return typeof overrides.conversationLoaded === "function"
        ? overrides.conversationLoaded()
        : (overrides.conversationLoaded ?? true);
    },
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
  };
  const Harness = () => <ChatView {...chatPortsFromFlat(flat)} />;
  return render(() => <Harness />);
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function texts(container: HTMLElement, selector: string): string[] {
  return [...container.querySelectorAll(selector)].map((node) => node.textContent ?? "");
}

// Opens a live Voice Dock in the single Chat. Each case supplies the reactive
// Chat state it varies and drives the fake session's callbacks.
async function openVoiceChat(overrides: Overrides = {}) {
  voiceMocks.openVoiceSession.mockReset();
  voiceMocks.openVoiceSession.mockImplementation(
    (options: { callbacks?: VoiceSessionCallbacks }) => ({
      chatId: "h1",
      start: vi.fn(async () => {}),
      hangUp: vi.fn(),
      pressStart: vi.fn(),
      pressEnd: vi.fn(),
      setMode: vi.fn(),
      setMuted: vi.fn(),
      callbacks: options.callbacks,
    }),
  );
  const screen = view({
    chat: { id: "h1", bot: "b1" } as Chat,
    featureFlags: { voice_realtime: true },
    commands: {
      command: vi.fn(async () => ({})),
      supportsVoiceInput: () => true,
      supportsVoiceSession: () => true,
    } as unknown as Commands,
    ...overrides,
  });
  flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__voice")));
  await waitFor(() => expect(screen.container.querySelector(".voice-dock")).not.toBeNull());
  const callbacks = (
    voiceMocks.openVoiceSession.mock.calls.at(-1)?.[0] as
      | { callbacks?: VoiceSessionCallbacks }
      | undefined
  )?.callbacks;
  return { screen, callbacks };
}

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
});

describe("ChatView", () => {
  it("mounts without an initialization error on its first render", () => {
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      view({ chat: { id: "h1", bot: "b1" } as Chat });
      flush();
      expect(consoleError).not.toHaveBeenCalled();
    } finally {
      consoleError.mockRestore();
    }
  });

  it("offers reconnect when Chat fails because this computer is offline", async () => {
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() => expect(desktopBridge.retryLocalComputer).toHaveBeenCalledTimes(1));
  });

  it("shows a calm connecting state while the Local Computer pairs, then collapses it", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "starting",
      message: null,
    }));
    const refreshed = vi.fn();
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() => expect(rendered.getByText("Connecting to this computer…")).toBeTruthy());
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
    expect(
      rendered.queryByText("Studio Laptop is offline, so nothing can run there now"),
    ).toBeNull();

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() => expect(rendered.queryByText("Connecting to this computer…")).toBeNull());
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
    expect(
      rendered.queryByText("Studio Laptop is offline, so nothing can run there now"),
    ).toBeNull();
    expect(refreshed).toHaveBeenCalledTimes(1);
  });

  it("keeps the stale offline error hidden after the refreshed Computer is online", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "starting",
      message: null,
    }));
    const [machine, setMachine] = createSignal<Computer | null>({ ...computer, online: false });
    const refreshed = vi.fn(async () => {
      setMachine({ ...computer, online: true });
    });
    const rendered = view({
      computer: machine,
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() => expect(rendered.getByText("Connecting to this computer…")).toBeTruthy());

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() => expect(refreshed).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(rendered.queryByText("Connecting to this computer…")).toBeNull());
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
    expect(
      rendered.queryByText("Studio Laptop is offline, so nothing can run there now"),
    ).toBeNull();
    expect(rendered.queryByRole("alert")).toBeNull();
  });

  it("keeps a newer shell event over an older status answer", async () => {
    let answerStatus!: (value: unknown) => void;
    desktopBridge.localComputerStatus = vi.fn(
      () =>
        new Promise<unknown>((resolve) => {
          answerStatus = resolve;
        }) as never,
    );
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() =>
      expect(rendered.queryByText("This computer cannot be reached.")).toBeNull(),
    );
    answerStatus({ paired: true, online: false, phase: "starting", message: null });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(rendered.queryByText("Connecting to this computer…")).toBeNull();
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("keeps the shell's connected event when a retry answers late", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "offline",
      message: null,
    }));
    let settleRetry!: (value: { ok: boolean; message?: string }) => void;
    desktopBridge.retryLocalComputer.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          settleRetry = resolve;
        }) as never,
    );
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() => expect(rendered.getByText("Connecting to this computer…")).toBeTruthy());

    desktopBridge.emitLocalComputerState({ phase: "connected" });
    await waitFor(() => expect(rendered.queryByText("Connecting to this computer…")).toBeNull());
    settleRetry({ ok: false, message: "late failure" });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(rendered.queryByText(/late failure/)).toBeNull();
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("refreshes Computers when an older shell has no link methods", async () => {
    desktopBridge.exposeLocalState = false;
    const refreshed = vi.fn();
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() => expect(desktopBridge.retryLocalComputer).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(refreshed).toHaveBeenCalledTimes(1));
    expect(rendered.queryByText("Connecting to this computer…")).toBeNull();
  });

  it("rereads the status of an older shell that cannot subscribe to events", async () => {
    desktopBridge.exposeLocalState = false;
    let reads = 0;
    desktopBridge.localComputerStatus = vi.fn(async () => {
      reads += 1;
      return reads === 1
        ? { paired: true, online: false, phase: "offline", message: null }
        : { paired: true, online: true, phase: "online", message: null };
    });
    const refreshed = vi.fn();
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
      onRefreshComputers: refreshed,
    });
    await waitFor(() => expect(desktopBridge.localComputerStatus).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(rendered.getByText("This computer cannot be reached.")).toBeTruthy(),
    );
    fireEvent.click(rendered.getByRole("button", { name: "Reconnect" }));
    await waitFor(() =>
      expect(rendered.queryByText("This computer cannot be reached.")).toBeNull(),
    );
    expect(refreshed).toHaveBeenCalledTimes(1);
  });

  it("shows the failure reason and a retry when pairing fails", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "offline",
      message: "The Local Computer did not connect.",
    }));
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(
        rendered.getByText("This computer cannot be reached. The Local Computer did not connect."),
      ).toBeTruthy(),
    );
    expect(rendered.getByRole("button", { name: "Reconnect" })).toBeTruthy();

    desktopBridge.emitLocalComputerState({ phase: "failed", message: "Pairing was refused." });
    await waitFor(() =>
      expect(
        rendered.getByText("This computer cannot be reached. Pairing was refused."),
      ).toBeTruthy(),
    );
  });

  it("does not read a stale online phase as connected while offline", async () => {
    desktopBridge.localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "online",
      message: "The Local Computer is not running.",
    }));
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "Studio Laptop is offline, so nothing can run there now",
    });
    await waitFor(() =>
      expect(
        rendered.getByText("This computer cannot be reached. The Local Computer is not running."),
      ).toBeTruthy(),
    );
    expect(rendered.queryByText("Connecting to this computer…")).toBeNull();
  });

  it("stays quiet while this computer is offline and leaves another failure alone", () => {
    const offline = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
    });
    expect(offline.queryByText("This computer cannot be reached.")).toBeNull();
    cleanup();

    const provider = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      error: "The Provider rejected the credential.",
    });
    expect(provider.queryByText("This computer cannot be reached.")).toBeNull();
    expect(provider.getByText("The Provider rejected the credential.")).toBeTruthy();
  });

  it("does not blame this computer for a remote action's offline failure", () => {
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 1,
      actions: [
        {
          step: 1,
          action: "act1",
          tool: "shell",
          status: "failed",
          error: "Studio Laptop is offline, so nothing can run there now",
          image: null,
          computer: "p2",
        } as RunActivity["actions"][number],
      ],
      plan: [],
      files: [],
      error: null,
      usage: null,
    };
    const rendered = view({
      computer: { ...computer, online: false },
      localComputerId: "p1",
      activity,
    });
    expect(rendered.queryByText("This computer cannot be reached.")).toBeNull();
  });

  it("asks a non-owner before leaving a Group", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }],
      status: "idle",
      active_runs: [],
    };
    const onGroupAction = vi.fn().mockResolvedValue(null);
    const screen = view({
      account: { ...account, id: "u2", display_name: "Grace" },
      group,
      onGroupAction,
    });
    const more = element<HTMLButtonElement>(screen.container, ".chat__group-more");
    expect(more.getAttribute("aria-label")).toBe("More actions for Launch");
    flush(() => fireEvent.click(more));
    // The menu takes the keyboard: its first action is focused and the arrow
    // keys walk the list.
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(screen.baseElement, '[data-group-action="threads"]'),
      ),
    );
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(element(screen.baseElement, '[data-group-action="board"]'));
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(element(screen.baseElement, '[data-group-action="mute"]'));
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(
      element(screen.baseElement, '[data-group-action="export"]'),
    );
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(element(screen.baseElement, '[data-group-action="leave"]'));
    let action = element<HTMLButtonElement>(screen.baseElement, '[data-group-action="leave"]');
    action.focus();
    flush(() => fireEvent.click(action));
    const dialog = await waitFor(() => element(screen.baseElement, ".group-action"));
    expect(dialog.textContent).toContain("Leave Launch?");
    expect(dialog.getAttribute("role")).toBe("alertdialog");
    expect(dialog.getAttribute("aria-describedby")).toBe(
      element(screen.baseElement, ".group-action .dialog__text").id,
    );
    expect(onGroupAction).not.toHaveBeenCalled();
    const cancel = [
      ...screen.baseElement.querySelectorAll<HTMLButtonElement>(".group-action button"),
    ].find((known) => known.textContent === "Cancel");
    if (!cancel) throw new Error("no Cancel confirmation");
    flush(() => fireEvent.click(cancel));
    await waitFor(() => expect(screen.baseElement.querySelector(".group-action")).toBeNull());
    // The menu item that opened the dialog is gone, so the header's overflow
    // trigger takes the focus back.
    expect(document.activeElement).toBe(more);
    flush(() => fireEvent.click(more));
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(screen.baseElement.querySelector(".chat__group-menu")).toBeNull());
    expect(document.activeElement).toBe(more);
    flush(() => fireEvent.click(more));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(screen.baseElement, '[data-group-action="threads"]'),
      ),
    );
    action = element<HTMLButtonElement>(screen.baseElement, '[data-group-action="leave"]');
    flush(() => fireEvent.click(action));
    const leave = [
      ...screen.baseElement.querySelectorAll<HTMLButtonElement>(".group-action button"),
    ].find((known) => known.textContent === "Leave Group");
    if (!leave) throw new Error("no Leave Group confirmation");
    flush(() => fireEvent.click(leave));
    await waitFor(() => expect(onGroupAction).toHaveBeenCalledWith("leave"));
  });

  it("offers Hosted Screen and remote Local Watch only when their grants match", () => {
    // A Hosted Computer the Space runs in its own process has no display.
    const without = view({ computer: { ...computer, kind: "hosted", screen: false } });
    expect(without.container.querySelector(".chat__screen")).toBeNull();

    const withScreen = view({ computer: { ...computer, kind: "hosted", screen: true } });
    expect(element(withScreen.container, ".chat__screen")).toBeTruthy();

    // A same-machine or unknown Local Computer offers no screen entry, and a
    // stale open request must not mount the remote screen either.
    const local = view({
      computer: {
        ...computer,
        kind: "local",
        screen: true,
        supports_local_viewing: true,
        supports_local_control: true,
      },
      screenOpen: true,
      localComputerId: computer.id,
    });
    expect(local.container.querySelector(".chat__screen")).toBeNull();
    expect(local.container.querySelector(".screen")).toBeNull();

    const remote = view({
      computer: {
        ...computer,
        kind: "local",
        screen: true,
        supports_local_viewing: true,
        supports_local_control: false,
      },
      localComputerId: null,
    });
    expect(element(remote.container, ".chat__screen").textContent).toContain("Watch");

    const controllable = view({
      computer: {
        ...computer,
        kind: "local",
        screen: true,
        supports_local_viewing: true,
        supports_local_control: true,
      },
      localComputerId: null,
    });
    expect(element(controllable.container, ".chat__screen").textContent).toContain("Screen");
    expect(element(controllable.container, ".chat__screen").textContent).not.toContain("Watch");

    const sameMachine = view({
      computer: { ...computer, kind: "local", screen: true, supports_local_viewing: true },
      localComputerId: computer.id,
    });
    expect(sameMachine.container.querySelector(".chat__screen")).toBeNull();

    const sharedBot = view({
      bot: { ...bot, owner: "u2" },
      computer: { ...computer, kind: "local", screen: true, supports_local_viewing: true },
      localComputerId: null,
    });
    expect(sharedBot.container.querySelector(".chat__screen")).toBeNull();
  });

  it("sends on Enter and keeps Shift+Enter for a new line", async () => {
    const sent: string[] = [];
    const screen = view({
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    flush(() => fireEvent.input(input, { target: { value: "one" } }));
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(sent).toEqual([]);

    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(sent).toEqual(["one"]));
    // The composer takes the Message it sent.
    expect(input.value).toBe("");
  });

  it("refuses an empty Message", async () => {
    const sent: string[] = [];
    const screen = view({
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });

    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));
    await Promise.resolve();
    expect(sent).toEqual([]);
    // The send action stays out of reach while there is nothing to send.
    expect(element<HTMLButtonElement>(screen.container, ".btn--primary").disabled).toBe(true);
  });

  it("attaches a file and lets it be removed", () => {
    const screen = view();
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const file = new File(["x"], "notes.txt", { type: "text/plain" });

    fireEvent.change(picker, { target: { files: [file] } });
    flush();
    expect(screen.container.querySelector(".attachment__name")?.textContent).toBe("notes.txt");

    fireEvent.click(element(screen.container, ".attachment__remove"));
    flush();
    expect(screen.container.querySelector(".attachment")).toBeNull();
  });

  it("keeps the words that tell same-series attachments apart and their full names readable", () => {
    const screen = view();
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const chinese = "春季发布会 · 媒体邀请函（上海场）-中文渠道确认版-v3.md";
    const english = "春季发布会 · 媒体邀请函（上海场）-英文渠道确认版-v3.md";

    flush(() =>
      fireEvent.change(picker, {
        target: {
          files: [
            new File(["a"], chinese, { type: "text/markdown" }),
            new File(["bb"], english, { type: "text/markdown" }),
          ],
        },
      }),
    );

    const cards = [...screen.container.querySelectorAll<HTMLElement>(".attachment")];
    expect(cards).toHaveLength(2);
    expect(cards.map((card) => card.querySelector(".attachment__name")?.textContent)).toEqual([
      "中文渠道确认版",
      "英文渠道确认版",
    ]);
    expect(cards[0]?.querySelector(".attachment__version")?.textContent).toBe("v3");
    expect(cards[0]?.querySelector(".attachment__extension")?.textContent).toBe("md");
    expect(cards[0]?.textContent).toContain("1 B");
    // The complete real name is the control's accessible name, a touch on the
    // card reveals it in place, and no native browser tooltip replaces it.
    const first = cards[0];
    const second = cards[1];
    if (!first || !second) throw new Error("missing attachment cards");
    const open = element<HTMLButtonElement>(first, ".attachment__open");
    expect(open.getAttribute("aria-label")).toBe(`${chinese}, 1 B`);
    expect(open.getAttribute("aria-expanded")).toBe("false");
    expect(first.querySelector(".attachment__full")).toBeNull();
    flush(() => fireEvent.click(open));
    expect(open.getAttribute("aria-expanded")).toBe("true");
    expect(first.querySelector(".attachment__full")?.textContent).toBe(chinese);
    const remove = element<HTMLButtonElement>(second, ".attachment__remove");
    expect(remove.getAttribute("aria-label")).toBe(t("chat.attachment.remove", { name: english }));

    // Removing one sibling leaves the other with its own context and tail.
    flush(() => fireEvent.click(remove));
    const remaining = screen.container.querySelectorAll<HTMLElement>(".attachment");
    expect(remaining).toHaveLength(1);
    expect(remaining[0]?.querySelector(".attachment__full")?.textContent).toBe(chinese);
  });

  it("keeps a Thread image's blob live through a failed send and revokes it after success", async () => {
    const originalCreate = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
    const originalRevoke = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");
    const create = vi.fn(() => "blob:thread-image");
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, value: create });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
    const naturalWidth = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockReturnValue(320);
    try {
      let outcome: "failed" | "sent" = "failed";
      const onSend = vi.fn(async () => outcome);
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        bots: [bot],
        messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
        commands: threadCommands(),
        onSend,
      });
      await waitFor(() => expect(screen.container.querySelector(".chat__reply")).toBeTruthy());
      flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".chat__reply")));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      const picker = element<HTMLInputElement>(screen.container, ".thread-view input[type=file]");
      flush(() =>
        fireEvent.change(picker, {
          target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
        }),
      );
      const preview = element<HTMLImageElement>(
        screen.container,
        ".thread-view .attachment__image",
      );
      expect(preview.src).toBe("blob:thread-image");
      expect(preview.naturalWidth).toBe(320);

      fireEvent.submit(element<HTMLFormElement>(screen.container, ".thread-view .composer"));
      await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
      expect(revoke).not.toHaveBeenCalled();
      expect(screen.container.querySelector(".thread-view .attachment__image")).toBeNull();

      await waitFor(() =>
        expect(screen.container.querySelector(".thread-view .attachment__image")).toBeTruthy(),
      );
      const restored = element<HTMLImageElement>(
        screen.container,
        ".thread-view .attachment__image",
      );
      expect(restored.src).toBe(preview.src);
      expect(restored.naturalWidth).toBe(320);
      expect(revoke).not.toHaveBeenCalled();

      outcome = "sent";
      fireEvent.submit(element<HTMLFormElement>(screen.container, ".thread-view .composer"));
      await waitFor(() => expect(revoke).toHaveBeenCalledTimes(1));
      expect(revoke).toHaveBeenCalledWith("blob:thread-image");
      expect(screen.container.querySelector(".thread-view .attachment__image")).toBeNull();
      screen.unmount();
      expect(revoke).toHaveBeenCalledTimes(1);
    } finally {
      naturalWidth.mockRestore();
      if (originalCreate) Object.defineProperty(URL, "createObjectURL", originalCreate);
      else Reflect.deleteProperty(URL, "createObjectURL");
      if (originalRevoke) Object.defineProperty(URL, "revokeObjectURL", originalRevoke);
      else Reflect.deleteProperty(URL, "revokeObjectURL");
    }
  });

  it("revokes a stashed Thread image when the Group unmounts before its send settles", async () => {
    const originalCreate = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
    const originalRevoke = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:pending-image"),
    });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
    let answer!: (outcome: "sent") => void;
    try {
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        bots: [bot],
        messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
        commands: threadCommands(),
        onSend: () =>
          new Promise<"sent">((resolve) => {
            answer = resolve;
          }),
      });
      await waitFor(() => expect(screen.container.querySelector(".chat__reply")).toBeTruthy());
      flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".chat__reply")));
      await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
      flush(() =>
        fireEvent.change(
          element<HTMLInputElement>(screen.container, ".thread-view input[type=file]"),
          {
            target: { files: [new File(["x"], "pending.png", { type: "image/png" })] },
          },
        ),
      );
      fireEvent.submit(element<HTMLFormElement>(screen.container, ".thread-view .composer"));
      await waitFor(() =>
        expect(screen.container.querySelector(".thread-view .attachment__image")).toBeNull(),
      );

      screen.unmount();
      expect(revoke).toHaveBeenCalledTimes(1);
      expect(revoke).toHaveBeenCalledWith("blob:pending-image");
      answer("sent");
      for (let turn = 0; turn < 6; turn += 1) await Promise.resolve();
      expect(revoke).toHaveBeenCalledTimes(1);
    } finally {
      if (originalCreate) Object.defineProperty(URL, "createObjectURL", originalCreate);
      else Reflect.deleteProperty(URL, "createObjectURL");
      if (originalRevoke) Object.defineProperty(URL, "revokeObjectURL", originalRevoke);
      else Reflect.deleteProperty(URL, "revokeObjectURL");
    }
  });

  it("quietly notes when a text-only model may not understand attached images", () => {
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: modelChoices,
      providers: modelProviders,
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const image = new File(["x"], "photo.png", { type: "image/png" });
    flush(() => fireEvent.change(picker, { target: { files: [image] } }));
    expect(screen.container.textContent).toContain("This model works with text only");
    // The note is gentle and never blocks the send.
    expect(element<HTMLButtonElement>(screen.container, ".composer__send").disabled).toBe(false);
  });

  it("omits the image note for a model that reads images", () => {
    const vision = [{ ...chatModel("m1", "Vision"), reads_images: true }];
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: vision,
      providers: modelProviders,
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).not.toContain("This model works with text only");
  });

  it("opens the Model chooser from the text-only image note", () => {
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: modelChoices,
      providers: modelProviders,
      onBotModel: vi.fn(async () => true),
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    const switchModel = element<HTMLButtonElement>(screen.container, ".composer__switch-model");
    expect(switchModel.textContent).toBe("Switch model");
    flush(() => fireEvent.click(switchModel));
    const modelPicker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!modelPicker) throw new Error("the Model chooser did not open");
    expect(modelPicker.textContent).toContain("GPT-4o");
  });

  it("offers Model settings directly when an unknown-metadata model receives an image", () => {
    const onOpenModelsSettings = vi.fn();
    const customModel: Model = {
      ...chatModel("m-alias", "my-custom"),
      scope: "space",
      source: { kind: "fallback" as const },
      metadata_unavailable: true,
      field_sources: {
        context_limit: "fallback",
        max_output: "fallback",
        reads_images: "fallback",
        tools: "fallback",
        thinking: "fallback",
        pricing: "unpriced",
      },
    };
    const screen = view({
      bot: { ...bot, model: "m-alias" },
      models: [customModel],
      providers: [
        {
          id: "p1",
          protocol: "openai_responses",
          base_url: "http://127.0.0.1:17840/v1",
          vendor: null,
        },
      ],
      onOpenModelsSettings,
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).toContain("specs are unknown");
    const settingsBtn = screen.getByRole("button", { name: "Model settings" });
    flush(() => fireEvent.click(settingsBtn));
    expect(onOpenModelsSettings).toHaveBeenCalledWith("m-alias", "space");
  });

  it("keeps the text-only notice when reads_images was stated even if other fields remain fallback", () => {
    const partialModel: Model = {
      ...chatModel("m-partial", "partial-model"),
      source: { kind: "fallback" as const },
      metadata_unavailable: true,
      field_sources: {
        context_limit: "fallback",
        max_output: "fallback",
        reads_images: "custom",
        tools: "fallback",
        thinking: "fallback",
        pricing: "unpriced",
      },
    };
    const screen = view({
      bot: { ...bot, model: "m-partial" },
      models: [partialModel],
      providers: [
        {
          id: "p1",
          protocol: "openai_responses",
          base_url: "http://127.0.0.1:17840/v1",
          vendor: null,
        },
      ],
      onOpenModelsSettings: vi.fn(),
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).toContain("This model works with text only");
    expect(screen.queryByRole("button", { name: "Model settings" })).toBeNull();
  });

  it("hides the switch-model button for a shared Bot the reader cannot change", () => {
    const screen = view({
      bot: { ...bot, owner: "u2", model: "m1" },
      models: modelChoices,
      providers: modelProviders,
      onBotModel: vi.fn(async () => true),
    });
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "photo.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.textContent).toContain("This model works with text only");
    expect(screen.container.querySelector(".composer__switch-model")).toBeNull();
  });

  it("warns when attaching an image in a Group whose member Bot uses a text-only Model", () => {
    const textBot = { ...bot, id: "b-text", name: "TextBot", model: "m1" };
    const visionBot = { ...bot, id: "b-vision", name: "VisionBot", model: "m2" };
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Teachers",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" }, role: "manage" },
        { member: { kind: "bot", id: "b-text" }, role: "post" },
        { member: { kind: "bot", id: "b-vision" }, role: "post" },
      ],
      status: "idle",
      active_runs: [],
    };
    const screen = view({
      group,
      bots: [textBot, visionBot],
      models: modelChoices,
      providers: modelProviders,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@TextBot please grade this" } }));
    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    flush(() =>
      fireEvent.change(picker, {
        target: { files: [new File(["x"], "essay.png", { type: "image/png" })] },
      }),
    );
    expect(screen.container.querySelector(".composer__image-warning")).not.toBeNull();
    expect(screen.container.textContent).toContain("TextBot uses a text-only model");
  });

  it("ties the visually hidden keyboard hint to the field", () => {
    const screen = view();
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const describedBy = input.getAttribute("aria-describedby");
    expect(describedBy).toBeTruthy();
    const hint = element<HTMLElement>(screen.container, `#${describedBy}`);
    expect(hint.classList.contains("composer__hint")).toBe(true);
    // The shared .sr-only class owns the visually hidden shape.
    expect(hint.classList.contains("sr-only")).toBe(true);
    expect(hint.textContent).toBe("Enter to send · Shift+Enter for a new line");
    // The field states its name explicitly instead of relying on placeholder.
    expect(input.getAttribute("aria-label")).toBeTruthy();
    expect(input.getAttribute("aria-label")).toBe(input.getAttribute("placeholder"));
  });

  it("keeps an open Model chooser across a save and returns from the effort layer", async () => {
    // The page answers a save by replacing both the Bot and the Model list.
    // The chooser stays the same mounted surface, so the reader can pick a
    // thinking level right after choosing the Model.
    const [currentBot, setCurrentBot] = createSignal<Bot>({ ...bot, model: "m1" });
    const [currentModels, setCurrentModels] = createSignal(modelChoices);
    const onBotModel = vi.fn(async (model: string | null, thinking: ThinkingLevel | null) => {
      setCurrentBot({ ...bot, model, thinking });
      setCurrentModels((known) => known.map((entry) => ({ ...entry })));
      return true;
    });
    const screen = view({
      bot: currentBot,
      models: currentModels,
      providers: modelProviders,
      onBotModel,
    });
    const trigger = screen.getByRole("button", { name: /Model GPT-5/ });
    flush(() => fireEvent.click(trigger));

    const picker = () => document.querySelector<HTMLElement>(".bot-model__picker");
    const row = (name: string) => {
      const found = [
        ...(picker()?.querySelectorAll<HTMLLabelElement>(".bot-model__row") ?? []),
      ].find((entry) => entry.querySelector(".bot-model__name")?.textContent === name);
      if (!found) throw new Error(`no ${name} row`);
      return found;
    };
    flush(() =>
      fireEvent.click(row("GPT-4o").querySelector('input[type="radio"]') as HTMLInputElement),
    );
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m2", null));
    expect(trigger.isConnected).toBe(true);
    expect(document.querySelectorAll(".chat-model").length).toBe(1);
    expect(picker()).not.toBeNull();
    expect(trigger.textContent).toContain("GPT-4o");

    // Four real levels do not fit the short segmented bar: the main list
    // carries one Thinking row naming the resolved default, and the levels
    // live one layer down in the same surface.
    expect(picker()?.querySelector(".bot-model__segmented")).toBeNull();
    const think = picker()?.querySelector<HTMLButtonElement>(".bot-model__think");
    if (!think) throw new Error("no Thinking row");
    expect(think.textContent).toContain("Thinking");
    expect(think.textContent).toContain("Default · Medium");
    flush(() => fireEvent.click(think));
    const highRow = [
      ...(picker()?.querySelectorAll<HTMLLabelElement>(
        ".bot-model__list--levels .bot-model__row",
      ) ?? []),
    ].find((row) => row.querySelector(".bot-model__name")?.textContent === "High");
    if (!highRow) throw new Error("no High level");
    const high = highRow.querySelector<HTMLInputElement>('input[type="radio"]');
    if (!high) throw new Error("no High radio");
    // The write settles before the levels take another choice.
    await waitFor(() => expect(high.disabled).toBe(false));
    flush(() => fireEvent.click(high));
    await waitFor(() => expect(onBotModel).toHaveBeenLastCalledWith("m2", "high"));
    // Choosing a level returns to the Model list in the same surface.
    await waitFor(() => expect(picker()?.querySelector(".bot-model__list--levels")).toBeNull());
    expect(picker()?.querySelector(".bot-model__list--models")).toBeTruthy();
  });

  it("shows a refused Model save above the composer pill, never inside it", async () => {
    const onBotModel = vi.fn(async () => false);
    const screen = view({
      bot: { ...bot, model: "m1" },
      models: modelChoices,
      providers: modelProviders,
      onBotModel,
    });
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Model GPT-5/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [...picker.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o",
    );
    if (!row) throw new Error("no GPT-4o row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));

    const alert = await waitFor(() =>
      element<HTMLElement>(screen.container, ".chat-model__error[role='alert']"),
    );
    expect(alert.textContent).toContain("did not save");
    const pill = element<HTMLElement>(screen.container, ".composer__pill");
    expect(pill.contains(alert)).toBe(false);
    expect(alert.compareDocumentPosition(pill) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // The single-line pill still holds only its own controls.
    expect(pill.querySelector(".chat-model__error")).toBeNull();
    expect(pill.textContent).not.toContain("did not save");
  });

  it("shows only Choose model and keeps the draft editable when another Model can be chosen", async () => {
    const onSend = vi.fn(async () => "sent" as const);
    const onBotModel = vi.fn(async () => true);
    const onBotSettings = vi.fn();
    const disabledDefault = {
      ...chatModel("m1", "GPT-5", true),
      overrides: { enabled: false },
    };
    const models = [disabledDefault, chatModel("m2", "GPT-4o")];
    const screen = view({
      bot: { ...bot, model: null, model_name: "Atlas" },
      models,
      providers: modelProviders,
      onSend,
      onBotModel,
      onBotSettings,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    // The Bot still follows a default that cannot run, and no choice was made
    // for the reader. The timeline stays quiet: the capsule is the one action.
    const trigger = await waitFor(() => screen.getByRole("button", { name: "Choose model" }));
    expect(trigger.classList.contains("bot-model__trigger--choose")).toBe(true);
    expect(screen.container.querySelector(".chat-onboarding")).toBeNull();
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(screen.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(screen.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    expect(onBotModel).not.toHaveBeenCalled();
    expect(input.disabled).toBe(false);

    flush(() => fireEvent.input(input, { target: { value: "keep this draft" } }));
    expect(input.value).toBe("keep this draft");

    // Sending only opens the chooser: no request, no upload, no cleared draft.
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    expect(onSend).not.toHaveBeenCalled();
    expect(input.value).toBe("keep this draft");
    expect(onBotSettings).not.toHaveBeenCalled();
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    // With no usable default, there is no follow switch to turn on falsely.
    expect(picker?.querySelector(".bot-model__setting .switch__input")).toBeNull();
    expect(picker?.textContent).not.toContain("GPT-5");
    expect(picker?.textContent).toContain("GPT-4o");

    // Closing the chooser returns to the same editable draft.
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeNull());
    expect(input.value).toBe("keep this draft");
    expect(input.disabled).toBe(false);
    // Enter on the draft opens the chooser too and sends nothing.
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    expect(onSend).not.toHaveBeenCalled();
    expect(input.value).toBe("keep this draft");
  });

  it("sends only after the reader chooses another Model and presses send", async () => {
    const [currentBot, setCurrentBot] = createSignal<Bot>({
      ...bot,
      model: "m-gone",
      model_name: "Atlas",
    });
    const onSend = vi.fn(async (_text: string) => "sent" as const);
    const onBotModel = vi.fn(async (model: string | null, thinking: ThinkingLevel | null) => {
      setCurrentBot({ ...bot, model, thinking });
      return true;
    });
    const screen = view({
      bot: currentBot,
      models: modelChoices,
      providers: modelProviders,
      onSend,
      onBotModel,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    await waitFor(() => expect(screen.getByRole("button", { name: "Choose model" })).toBeTruthy());
    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("the Model chooser did not open");
    expect(onSend).not.toHaveBeenCalled();
    expect(onBotModel).not.toHaveBeenCalled();

    const row = [
      ...picker.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
    ].find((entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o");
    if (!row) throw new Error("no GPT-4o row");
    // The save answers and the page replaces the Bot it holds.
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m2", null));
    // Choosing alone sends nothing; the chooser stays open.
    expect(onSend).not.toHaveBeenCalled();
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    // Closing and pressing send explicitly now sends the unchanged draft.
    const trigger = screen.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
    if (!trigger) throw new Error("no Model trigger");
    await waitFor(() => expect(trigger.disabled).toBe(false));
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeNull());
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    await waitFor(() => expect(onSend).toHaveBeenCalled());
    expect(onSend.mock.calls[0]?.[0]).toBe("hello");
  });

  it("does not treat a still-loading Model list as ready to send", async () => {
    const sent: string[] = [];
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const screen = view({
      models,
      providers: modelProviders,
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    // Loading is not an empty Space and shows no onboarding card; the draft
    // stays editable while the composer refuses to send.
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(input.disabled).toBe(false);
    flush(() => fireEvent.input(input, { target: { value: "wait for ready" } }));
    fireEvent.keyDown(input, { key: "Enter" });
    await Promise.resolve();
    expect(sent).toEqual([]);
    expect(input.value).toBe("wait for ready");
    expect(element<HTMLButtonElement>(screen.container, ".composer__send").disabled).toBe(true);

    flush(() => setModels(modelChoices));
    await waitFor(() =>
      expect(element<HTMLButtonElement>(screen.container, ".composer__send").disabled).toBe(false),
    );
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(sent).toEqual(["wait for ready"]));
  });

  it("segments up to three thinking levels beside Default and hides them for a quiet Model", async () => {
    const levels = {
      ...chatModel("m1", "GPT-5", true),
      thinking: {
        levels: (["low", "medium", "high"] as ThinkingLevel[]).map((level) => ({
          level,
          api: level,
        })),
      },
    };
    const quietModel = { ...chatModel("m2", "Plain"), thinks: false, thinking: null };
    const onBotModel = vi.fn(async () => true);
    const [currentBot, setCurrentBot] = createSignal<Bot>({ ...bot, model: "m1" });
    const screen = view({
      bot: currentBot,
      models: [levels, quietModel],
      providers: modelProviders,
      onBotModel,
    });
    flush(() => fireEvent.click(screen.getByRole("button", { name: /Model GPT-5/ })));
    const picker = () => document.querySelector<HTMLElement>(".bot-model__picker");
    const items = () =>
      [
        ...(picker()?.querySelectorAll<HTMLButtonElement>(
          ".bot-model__segmented .segmented__item",
        ) ?? []),
      ].map((item) => item.textContent?.trim());
    expect(items()).toEqual(["Default", "Low", "Medium", "High"]);
    const high = [
      ...(picker()?.querySelectorAll<HTMLButtonElement>(".bot-model__segmented .segmented__item") ??
        []),
    ].find((item) => item.textContent?.trim() === "High");
    if (!high) throw new Error("no High segment");
    flush(() => fireEvent.click(high));
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m1", "high"));

    // A Model that does not think has no thinking section at all.
    flush(() => setCurrentBot({ ...bot, model: "m2" }));
    await waitFor(() => expect(picker()?.querySelector(".bot-model__thinking")).toBeNull());
    expect(picker()?.querySelector(".bot-model__think")).toBeNull();
    expect(picker()?.querySelector(".bot-model__segmented")).toBeNull();
  });

  it("keeps the Message when the send fails", async () => {
    const screen = view({ onSend: async () => "failed" });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    flush(() => fireEvent.input(input, { target: { value: "keep me" } }));
    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));
    await waitFor(() => expect(input.value).toBe("keep me"));
  });

  it("sends a Group mention in place without opening a Thread", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const routes: (MessageRoute | undefined)[] = [];
    const screen = view({
      group,
      bots: [bot],
      messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
      onSend: async (_text, _file, route) => {
        routes.push(route);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    expect(screen.container.querySelector(".composer__mention")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const mention = [...screen.container.querySelectorAll<HTMLButtonElement>(".mention__row")].find(
      (candidate) => candidate.textContent?.includes("Scout"),
    );
    if (!mention) throw new Error("no Scout mention in the Group composer");
    flush(() => fireEvent.click(mention));
    expect(input.value).toBe("@Scout ");

    flush(() => fireEvent.input(input, { target: { value: "@Scout hello" } }));
    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));

    await waitFor(() => expect(routes).toHaveLength(1));
    expect(routes[0]).toEqual({ mentions: ["b1"], allBots: false, replyTo: null });
    expect(screen.container.querySelector(".thread-view")).toBeNull();
  });

  it("keeps a Group able to send while the Model list has not loaded", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const sent: string[] = [];
    const screen = view({
      group,
      bots: [bot],
      models: undefined,
      providers: modelProviders,
      onSend: async (text) => {
        sent.push(text);
        return "sent";
      },
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "hello group" } }));
    fireEvent.submit(element<HTMLFormElement>(screen.container, ".composer"));
    await waitFor(() => expect(sent).toEqual(["hello group"]));
  });

  it("opens a Thread with its composer focused from a Group reply icon", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const screen = view({
      group,
      bots: [bot],
      messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
    });

    const reply = element<HTMLButtonElement>(screen.container, ".chat__reply");
    expect(reply.textContent).toBe("");
    expect(reply.getAttribute("aria-label")).toBe("Reply to Scout");
    flush(() => fireEvent.click(reply));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).not.toBeNull());
    await waitFor(() =>
      expect(document.activeElement?.classList.contains("composer__input")).toBe(true),
    );

    // An open desktop Group Thread exposes the shared vertical resizer,
    // persists the resized workspace width, and restores it after wide mode.
    const resizer = screen.getByRole("separator", { name: "Thread width" });
    expect(resizer.getAttribute("aria-controls")).toBe("thread-pane");
    const initial = Number(resizer.getAttribute("aria-valuenow"));
    flush(() => fireEvent.keyDown(resizer, { key: "ArrowLeft", shiftKey: true }));
    expect(Number(resizer.getAttribute("aria-valuenow"))).toBe(initial + 32);
    expect(JSON.parse(localStorage.getItem("neha.pane-widths.v1") ?? "{}")).toMatchObject({
      workspace: initial + 32,
    });

    flush(() => fireEvent.click(screen.getByRole("button", { name: t("group.thread.expand") })));
    expect(screen.queryByRole("separator", { name: "Thread width" })).toBeNull();
    const [beside] = screen.getAllByRole("button", { name: t("group.thread.besideAria") });
    if (!beside) throw new Error("missing beside layout toggle");
    flush(() => fireEvent.click(beside));
    const restored = screen.getByRole("separator", { name: "Thread width" });
    expect(Number(restored.getAttribute("aria-valuenow"))).toBe(initial + 32);
  });

  it("stays live while a Run works, with no mode control", () => {
    const screen = view({ busy: true, status: "working", canStop: true });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");

    expect(input.disabled).toBe(false);
    expect(element<HTMLButtonElement>(screen.container, ".composer__attach").disabled).toBe(false);
    expect(screen.container.querySelector(".composer__mode")).toBeNull();
    expect(screen.container.querySelector(".composer__pending")).toBeNull();
    // A working Run offers Stop in the empty composer; the jobline names the
    // work without a second control or a separator, and the header keeps none.
    expect(screen.container.querySelector(".chat__job-stop")).toBeNull();
    expect(screen.container.querySelector(".chat__job-pipe")).toBeNull();
    expect(screen.container.querySelector(".chat__head .chat__stop")).toBeNull();
    const stop = element<HTMLButtonElement>(screen.container, ".composer__send");
    expect(stop.classList.contains("composer__primary")).toBe(true);
    expect(stop.classList.contains("composer__stop")).toBe(true);
    expect(stop.textContent?.trim()).toBe("");
    expect(stop.getAttribute("aria-label")).toBe(t("chat.stop.aria", { name: "Scout" }));
    expect(stop.querySelector(".composer__stop-icon use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-stop",
    );
    expect(stop.disabled).toBe(false);
  });

  it("uses the same working control for text, a File alone, and Stop", async () => {
    const onSend = vi.fn<ChatViewProps["onSend"]>().mockResolvedValue("sent");
    const onStop = vi.fn();
    const screen = view({ busy: true, status: "working", canStop: true, onSend, onStop });
    const action = element<HTMLButtonElement>(screen.container, ".composer__send");
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const stop = t("chat.stop.aria", { name: "Scout" });
    flush(() => fireEvent.input(input, { target: { value: " \n\t " } }));
    expect(action.getAttribute("aria-label")).toBe(stop);
    expect(action.type).toBe("button");

    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    expect(action.type).toBe("submit");
    expect(action.getAttribute("aria-label")).toBe(t("chat.send"));
    expect(action.textContent).toBe("");
    flush(() => fireEvent.click(action, { detail: 1 }));
    expect(onSend.mock.calls[0]?.[0]).toBe("hello");
    expect(action.getAttribute("aria-label")).toBe(stop);
    flush(() => fireEvent.click(action, { detail: 2 }));
    expect(onStop).not.toHaveBeenCalled();

    const picker = element<HTMLInputElement>(screen.container, "input[type=file]");
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    flush(() => fireEvent.change(picker, { target: { files: [file] } }));
    expect(action.getAttribute("aria-label")).toBe(t("chat.send"));
    flush(() => fireEvent.click(action));
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(2));
    expect(onSend.mock.calls[1]?.[0]).toBe("");
    expect(onSend.mock.calls[1]?.[1]).toEqual([file]);
    expect(action.getAttribute("aria-label")).toBe(stop);
    flush(() => fireEvent.click(action, { detail: 1 }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("does not reinterpret Enter, composition or a held press as Stop", async () => {
    const onSend = vi.fn<ChatViewProps["onSend"]>().mockResolvedValue("sent");
    const onStop = vi.fn();
    const screen = view({ busy: true, status: "working", canStop: true, onSend, onStop });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const action = element<HTMLButtonElement>(screen.container, ".composer__send");

    fireEvent.keyDown(input, { key: "Enter" });
    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    fireEvent.pointerDown(action);
    // Focusing the draft can blur the button while the pointer stays down.
    fireEvent.focusOut(action, { relatedTarget: input });
    flush(() => fireEvent.input(input, { target: { value: "   " } }));
    flush(() => fireEvent.click(action, { detail: 1 }));
    fireEvent.keyDown(input, { key: "Enter" });

    flush(() => fireEvent.input(input, { target: { value: "ni hao" } }));
    fireEvent.compositionStart(input);
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
    fireEvent.pointerDown(action);
    fireEvent.compositionEnd(input);
    flush(() => fireEvent.click(action, { detail: 1 }));
    expect(onSend).not.toHaveBeenCalled();
    expect(onStop).not.toHaveBeenCalled();
    flush(() => fireEvent.input(input, { target: { value: "你好" } }));
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(onSend).toHaveBeenCalledTimes(1));
    expect(onSend.mock.calls[0]?.[0]).toBe("你好");
    expect(onStop).not.toHaveBeenCalled();

    // A pointer dragged away without a click cannot swallow a later
    // activation by assistive technology.
    flush(() => fireEvent.input(input, { target: { value: "unused" } }));
    fireEvent.pointerDown(action);
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    flush(() => fireEvent.click(action, { detail: 0 }));
    expect(onStop).toHaveBeenCalledTimes(1);
  });

  it("shows Stop only while the followed Run can be stopped", () => {
    const idle = view({ status: "idle" });
    expect(idle.container.querySelector(".chat__job-stop")).toBeNull();
    expect(idle.container.querySelector(".chat__live")).toBeNull();
    expect(idle.container.querySelector(".composer__send.composer__stop")).toBeNull();

    // A Run in the queue has done nothing yet, so the control it does not show
    // is the one it must not offer.
    const queued = view({ status: "working", busy: true });
    expect(queued.container.querySelector(".chat__job-stop")).toBeNull();
    expect(queued.container.querySelector(".chat__live")).toBeNull();
    expect(queued.container.querySelector(".composer__send.composer__stop")).toBeNull();

    const running = view({ status: "working", busy: true, canStop: true });
    expect(running.container.querySelector(".composer__send.composer__stop")).toBeTruthy();
    expect(running.container.querySelector(".chat__job-stop")).toBeNull();
    expect(running.container.querySelector(".chat__head .chat__stop")).toBeNull();
    running.unmount();

    // A waiting Run keeps its jobline Stop and names the queue on the
    // composer's disabled end control.
    const waiting = view({ status: "waiting", busy: true, canStop: true });
    expect(waiting.container.querySelector(".composer__send.composer__stop")).toBeNull();
    expect(element<HTMLButtonElement>(waiting.container, ".composer__send").textContent).toBe(
      "Queue",
    );
    expect(waiting.container.querySelector(".chat__job-stop")).toBeTruthy();
    expect(waiting.container.querySelector(".chat__head .chat__stop")).toBeNull();
  });

  it("sends the followed Run's stop once, and says it is stopping", () => {
    let stops = 0;
    const screen = view({
      status: "working",
      busy: true,
      canStop: true,
      onStop: () => {
        stops += 1;
      },
    });
    fireEvent.click(element(screen.container, ".composer__send"));
    expect(stops).toBe(1);

    // A stop on its way takes no second press.
    screen.unmount();
    const stopping = view({
      status: "working",
      busy: true,
      canStop: true,
      stopping: true,
      onStop: () => {
        stops += 1;
      },
    });
    const stop = element<HTMLButtonElement>(stopping.container, ".composer__send");
    expect(stop.classList.contains("composer__stop")).toBe(true);
    expect(stop.getAttribute("aria-label")).toBe(t("chat.stopping"));
    expect(stop.getAttribute("aria-busy")).toBe("true");
    expect(stop.disabled).toBe(true);
    fireEvent.click(stop);
    expect(stops).toBe(1);
  });

  it("opens the waiting Run from the jobline and keeps one Stop beside it", () => {
    let openedRun: string | null = null;
    const request: Message = {
      ...message("write it", "user", "2026-01-01T09:00:00.000Z", "m1"),
      run: "r1",
    };
    const screen = view({
      status: "waiting",
      busy: true,
      canStop: true,
      approvals: [firstUse],
      messages: [request],
      onOpenRun: (run) => {
        openedRun = run;
      },
    });
    const head = element<HTMLButtonElement>(screen.container, ".chat__job-head");
    expect(head.textContent).toContain("Waiting for your approval");
    expect(screen.container.querySelectorAll(".chat__stop")).toHaveLength(1);
    expect(screen.container.querySelector(".chat__head .chat__stop")).toBeNull();
    flush(() => fireEvent.click(head));
    expect(openedRun).toBe("r1");
  });

  it("opens Run details from the jobline's expanded work", () => {
    let openedRun: string | null = null;
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 7,
      actions: [],
      plan: [{ title: "Search the inbox", state: "doing" }],
      files: [],
      error: null,
      usage: null,
    };
    const request: Message = {
      ...message("work", "user", "2026-01-01T09:00:00.000Z", "m1"),
      run: "r1",
    };
    const screen = view({
      activity,
      messages: [request],
      busy: true,
      status: "working",
      canStop: true,
      onOpenRun: (run) => {
        openedRun = run;
      },
    });
    expect(
      element<HTMLButtonElement>(screen.container, ".composer__send.composer__stop"),
    ).toBeTruthy();
    expect(screen.container.querySelector(".chat__job-stop")).toBeNull();
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".activity__head")));
    const full = element<HTMLButtonElement>(screen.container, ".activity__view-full");
    expect(full.textContent).toContain("View full process");
    flush(() => fireEvent.click(full));
    expect(openedRun).toBe("r1");
  });

  it("keeps a Group's Stop in the header and adds no single-chat jobline", () => {
    const screen = view({
      group: testGroup(),
      bots: [bot],
      status: "working",
      busy: true,
      canStop: true,
    });
    const stop = element<HTMLButtonElement>(screen.container, ".chat__stop");
    expect(stop.closest(".chat__head")).toBeTruthy();
    expect(screen.container.querySelector(".chat__job-stop")).toBeNull();
    expect(screen.container.querySelector(".chat__jobline")).toBeNull();
  });

  it("names a waiting Question and credential by their own kind in the jobline", () => {
    const question: QuestionView = {
      question: "q1",
      answer: null,
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    };
    const asked = view({ status: "idle", questions: { q1: question } });
    const askedHead = element<HTMLElement>(asked.container, ".chat__job-head");
    expect(askedHead.textContent).toContain("Bot has a question");
    expect(askedHead.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-message");

    const request: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "API_KEY",
      label: "Server key",
      purpose: "call the server",
      saved: false,
      declined: false,
    };
    const waiting = view({ status: "idle", credentials: [request] });
    const waitingHead = element<HTMLElement>(waiting.container, ".chat__job-head");
    expect(waitingHead.textContent).toContain("Waiting for a credential");
    expect(waitingHead.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-key");
  });

  it("keeps Stop and a short Run-details entry on the jobline during a voice conversation", async () => {
    const [status, setStatus] = createSignal<ChatStatus>("idle");
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const [messages, setMessages] = createSignal<Message[]>([]);
    const openedRuns: string[] = [];
    const { screen } = await openVoiceChat({
      status,
      approvals,
      messages,
      canStop: true,
      onOpenRun: (run) => {
        openedRuns.push(run);
      },
    });

    flush(() => setStatus("working"));
    await waitFor(() =>
      expect(element<HTMLButtonElement>(screen.container, ".chat__job-stop")).toBeTruthy(),
    );
    const workRow = element<HTMLElement>(screen.container, ".chat__jobline");
    expect(workRow.textContent).not.toContain("Working");
    expect(workRow.textContent).not.toContain("Thinking");
    expect(element<HTMLButtonElement>(screen.container, ".chat__job-stop")).toBeTruthy();

    const request: Message = {
      ...message("write it", "user", "2026-01-01T09:00:00.000Z", "m1"),
      run: "r1",
    };
    flush(() => {
      setMessages([request]);
      setApprovals([firstUse]);
      setStatus("waiting");
    });
    await waitFor(() =>
      expect(element<HTMLElement>(screen.container, ".chat__job-head").textContent).toContain(
        "View process",
      ),
    );
    const head = element<HTMLElement>(screen.container, ".chat__job-head");
    expect(head.textContent).not.toContain("Waiting");
    expect(screen.container.querySelector(".composer__pending")).toBeNull();
    flush(() => fireEvent.click(head));
    expect(openedRuns).toEqual(["r1"]);
    expect(
      element<HTMLButtonElement>(screen.container, ".chat__job-stop").closest(".chat__live"),
    ).toBeTruthy();
  });

  it("allows a spoken Question answer only while it is the sole waiting item", async () => {
    const [questions, setQuestions] = createSignal<Record<string, QuestionView>>({});
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const { screen, callbacks } = await openVoiceChat({
      questions,
      approvals,
    });
    const question: QuestionView = {
      question: "q1",
      answer: null,
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    };
    flush(() => {
      setQuestions({ q1: question });
      callbacks?.onWaiting?.({ kind: "question", summary: "Pick one" });
      callbacks?.onPhase?.("waiting");
      callbacks?.onMode?.("push_to_talk");
    });
    const talk = () => screen.getByRole<HTMLButtonElement>("button", { name: "Hold to talk" });
    expect(talk().disabled).toBe(false);
    expect(screen.container.querySelector(".voice-dock__hint")?.textContent).toBe(
      t("chatActions.voiceDock.answerAloudHint"),
    );

    // A second wait (an Approval) makes the Question ineligible for a spoken
    // answer; the Dock points at the card instead.
    flush(() => setApprovals([firstUse]));
    await waitFor(() =>
      expect(screen.container.querySelector(".voice-dock__hint")?.textContent).toBe(
        t("chatActions.voiceDock.answerSoleHint"),
      ),
    );
    expect(talk().disabled).toBe(true);
  });

  it("never guesses which of two concurrent Approvals the voice wait means", async () => {
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const { screen, callbacks } = await openVoiceChat({ approvals });
    const second = { ...firstUse, approval: "a2", run: "r2" };
    flush(() => {
      setApprovals([firstUse]);
      callbacks?.onWaiting?.({ kind: "approval", summary: "Approve the write" });
      callbacks?.onPhase?.("waiting");
    });
    const jump = await screen.findByRole("button", { name: "View card" });
    jump.focus();
    flush(() => setApprovals([firstUse, second]));
    expect(screen.queryByRole("button", { name: "View card" })).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(element(screen.container, ".voice-dock")),
    );
    flush(() => setApprovals([second]));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "View card" })));
    await waitFor(() =>
      expect(document.activeElement).toBe(element(screen.container, '[data-approval="a2"]')),
    );
  });

  it("shows the Dock's jump only when a waiting Card's actions are out of view", async () => {
    const [status, setStatus] = createSignal<ChatStatus>("idle");
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const { screen, callbacks } = await openVoiceChat({
      status,
      approvals,
      messages: [
        {
          ...message("write it", "user", "2026-01-01T09:00:00.000Z", "m1"),
          run: "r1",
        },
      ],
    });

    flush(() => {
      setStatus("waiting");
      setApprovals([firstUse]);
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-approval="a1"]')).not.toBeNull(),
    );
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    installStreamLayout(stream, {
      scrollTop: 0,
      scrollHeight: 1000,
      clientHeight: 400,
      tops: {},
    });
    const card = element<HTMLElement>(screen.container, '[data-approval="a1"]');
    const actions = element<HTMLElement>(card, ".approval__actions");
    let actionTop = 700;
    actions.getBoundingClientRect = () =>
      ({
        top: actionTop,
        bottom: actionTop + 40,
        left: 0,
        right: 500,
        width: 500,
        height: 40,
        x: 0,
        y: actionTop,
        toJSON: () => ({}),
      }) as DOMRect;

    flush(() => {
      callbacks?.onWaiting?.({ kind: "approval", summary: "Approve the write" });
      callbacks?.onPhase?.("waiting");
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "View card" })).toBeTruthy());

    const scrolled: Element[] = [];
    const restore = mockScrollIntoView((target) => scrolled.push(target));
    try {
      flush(() => fireEvent.click(screen.getByRole("button", { name: "View card" })));
      await waitFor(() => expect(document.activeElement).toBe(card));
      expect(scrolled).toContain(actions);
      expect(document.activeElement?.classList.contains("btn")).toBe(false);

      actionTop = 100;
      fireEvent.scroll(stream);
      await waitFor(() => expect(screen.queryByRole("button", { name: "View card" })).toBeNull());
    } finally {
      restore();
    }
  });

  it("keeps the read-failed retry Banner while the composer owns an upload error", async () => {
    const retry = vi.fn();
    const screen = view({
      error: "The file could not be uploaded. Try again.",
      readFailed: true,
      onRetryWorkspace: retry,
      onSend: async () => "failed",
    });
    const fileInput = element<HTMLInputElement>(screen.container, 'input[type="file"]');
    flush(() =>
      fireEvent.change(fileInput, {
        target: { files: [new File(["x"], "notes.txt", { type: "text/plain" })] },
      }),
    );
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "hello" } }));
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));

    await waitFor(() => expect(element(screen.container, ".composer__failure")).toBeTruthy());
    const banner = await waitFor(() => element<HTMLElement>(screen.container, ".banner--inchat"));
    expect(banner.textContent).toContain("This refresh did not finish.");
    expect(banner.textContent).toContain("Try again");
    expect(screen.container.querySelector(".composer__retry")).toBeTruthy();
  });

  it("names the Bot and the wait in one quiet header line", () => {
    // The reference's header carries the identity and the state marks alone;
    // the Computer kind and its online state live in the Bot's details panel
    // and the Computer panel.
    const screen = view({
      status: "waiting",
      approvals: [firstUse],
      attentionEntries: [
        {
          kind: "approval",
          approval: { ...firstUse, acting: "u1" } as never,
          conversation: { id: "h1" } as never,
          conversationId: "h1",
          bot: "b1",
          botName: "Scout",
          detail: "run",
          waitingOn: "u1",
        },
      ],
    });
    const header = element(screen.container, ".chat__head").textContent ?? "";
    expect(header).toContain("Scout");
    expect(header).not.toContain("Local Computer");
    expect(header).not.toContain("Online");
    expect(screen.container.querySelector(".chat__sub")).toBeNull();
    expect(element(screen.container, ".wait-jump").getAttribute("aria-label")).toContain(
      "Approval needed",
    );
  });

  it("opens the Bot's details from one identity control", () => {
    let opened = 0;
    const screen = view({
      onBot: () => {
        opened += 1;
      },
    });
    const control = element<HTMLButtonElement>(screen.container, ".chat__name");
    expect(control.getAttribute("aria-label")).toBe("Open details for Scout");

    const picture = control.querySelector(".chat__avatar");
    if (!picture) throw new Error("no picture inside the identity control");
    flush(() => fireEvent.click(picture));
    expect(opened).toBe(1);
    flush(() => fireEvent.click(control));
    expect(opened).toBe(2);
  });

  it("keeps one current plan entry above the composer, outside scrolling history", () => {
    const activity: RunActivity = {
      run: "r1",
      bot: "b1",
      step: 7,
      actions: [],
      plan: [{ title: "整理马克思政治经济学知识", state: "doing" }],
      files: [],
      error: null,
      usage: null,
    };
    const working = view({ busy: true, status: "working", activity });
    const focus = working.getByText("整理马克思政治经济学知识");
    expect(focus.closest(".chat__stream")).toBeNull();
    expect(focus.closest(".chat__live")).toBeTruthy();
    const disclosure = element<HTMLButtonElement>(working.container, ".activity__head");
    expect(disclosure.getAttribute("aria-expanded")).toBe("false");
    expect(disclosure.getAttribute("aria-controls")).toBeTruthy();
    // The single Chat's jobline names the work with a moving state mark, not
    // a second Bot picture beside the header's identity.
    expect(disclosure.querySelector(".activity__job-spin")).toBeTruthy();
    flush(() => fireEvent.click(disclosure));
    const panel = working.container.querySelector(".chat__live .activity__panel");
    expect(panel).toBeTruthy();
    expect(panel?.textContent).toContain("整理马克思政治经济学知识");
    expect(working.queryByRole("dialog", { name: "Run details" })).toBeNull();
  });

  it("gates the failed-Run Continue shortcut on writability and model readiness", () => {
    const failedActivity: RunActivity = {
      run: "r-fail",
      bot: "b1",
      step: 2,
      actions: [],
      plan: [],
      files: [],
      error: "I could not answer: the Provider cut the reply at its output limit",
      errorCode: "truncated",
      usage: null,
    };
    const onSend = vi.fn(async () => "sent" as const);
    const ready = view({
      status: "failed",
      activity: failedActivity,
      onSend,
    });
    const continueBtn = ready.getByRole("button", { name: "Continue" });
    flush(() => fireEvent.click(continueBtn));
    expect(onSend).toHaveBeenCalledWith("Continue", []);

    const modelBlocked = view({
      status: "failed",
      activity: failedActivity,
      models: [],
      onSend,
    });
    expect(modelBlocked.queryByRole("button", { name: "Continue" })).toBeNull();

    const unavailable = view({
      status: "failed",
      activity: failedActivity,
      chat: {
        id: "c1",
        bot: "b1",
        owner: "u1",
        status: "failed",
        active_run: null,
        plan: null,
        bot_usable: false,
      },
      onSend,
    });
    expect(unavailable.queryByRole("button", { name: "Continue" })).toBeNull();
  });

  it("keeps a burst of turns under one centred time group", () => {
    const t0 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const t2 = new Date(2026, 0, 1, 9, 0, 2).toISOString();
    const screen = view({
      messages: [
        message("one", "bot", t0, "m1"),
        message("two", "bot", t1, "m2"),
        message("three", "user", t2, "m3"),
      ],
    });

    // No author row repeats the header's identity; each turn keeps a hidden
    // label so assistive tech still hears who wrote it.
    expect(screen.container.querySelectorAll(".chat__author")).toHaveLength(0);
    expect(texts(screen.container, ".chat__turn > .sr-only")).toEqual(["Scout", "Scout", "Mira"]);
    // The burst sits under the day's one centred label, which states its
    // time; an author change does not open a second group.
    expect(texts(screen.container, ".chat__day")).toEqual([`Thu, Jan 1 · ${timeOfDay(t0)}`]);
    expect(screen.container.querySelectorAll(".chat__time")).toHaveLength(0);
  });

  it("uses only the time for a conversation starting today", () => {
    const at = new Date(2026, 5, 18, 12, 0, 0).toISOString();
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(at) });
    try {
      const screen = view({ messages: [message("today", "bot", at, "m1")] });
      expect(texts(screen.container, ".chat__day")).toEqual([timeOfDay(at)]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("opens a new centred time group after a lull", () => {
    const t0 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const t2 = new Date(2026, 0, 1, 9, 6, 0).toISOString();
    const screen = view({
      messages: [
        message("one", "bot", t0, "m1"),
        message("two", "bot", t1, "m2"),
        // Six minutes later the next span starts.
        message("later", "user", t2, "m3"),
      ],
    });

    // The first span opens under the day label; the later one opens under its
    // own centred time.
    expect(texts(screen.container, ".chat__day")).toHaveLength(1);
    expect(texts(screen.container, ".chat__time")).toEqual([timeOfDay(t2)]);
  });

  it("separates the days with a centred label that states the time too", () => {
    const day1 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const day1Next = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const day2 = new Date(2026, 0, 2, 9, 0, 0).toISOString();
    const screen = view({
      messages: [
        message("one", "user", day1, "m1"),
        message("two", "bot", day1Next, "m2"),
        message("three", "user", day2, "m3"),
      ],
    });

    // One label per day, and the second day's first span has no second time
    // line: the day label is that span's group header.
    expect(screen.container.querySelectorAll(".chat__day")).toHaveLength(2);
    expect(texts(screen.container, ".chat__day")[1]).toContain("Jan 2");
    expect(texts(screen.container, ".chat__day")[1]).toContain(timeOfDay(day2));
    expect(screen.container.querySelectorAll(".chat__time")).toHaveLength(0);
  });

  it("lays out the Group Stream with outside authors, author times, and a dated divider", () => {
    const t0 = new Date(2026, 0, 1, 9, 0, 0).toISOString();
    const t1 = new Date(2026, 0, 1, 9, 0, 1).toISOString();
    const t2 = new Date(2026, 0, 1, 9, 6, 0).toISOString();
    const t3 = new Date(2026, 0, 1, 9, 6, 1).toISOString();
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot],
      users: [{ id: "u3", display_name: "Linus" } as User],
      messages: [
        {
          ...message("Morning", "user", t0, "m1"),
          author: { kind: "user", id: "u3" },
        },
        message("Checked", "bot", t1, "m2"),
        message("Mine", "user", t2, "m3"),
        {
          ...message("Who", "user", t3, "m4"),
          author: { kind: "user", id: "u-unknown" },
        },
      ],
    });
    expect(element(screen.container, "section.chat").className).toContain("chat--group");
    expect(element(screen.container, ".chat__stream").className).toContain("chat__stream--group");
    // A time belongs to its author; even after a lull it is read once.
    const day = element<HTMLElement>(screen.container, ".chat__day-label");
    expect(day.querySelector(".chat__day-calendar")).toBeTruthy();
    expect(day.textContent).toContain("Jan 1");
    expect(day.textContent).not.toContain(timeOfDay(t0));
    expect(screen.container.querySelector(".chat__time")).toBeNull();

    expect(texts(screen.container, ".chat__author")).toEqual(["Linus", "Scout", "Mira", "Member"]);
    expect(texts(screen.container, ".chat__author-time")).toEqual([
      timeOfDay(t0),
      timeOfDay(t1),
      timeOfDay(t2),
      timeOfDay(t3),
    ]);
    expect(screen.container.querySelectorAll(".chat__author-avatar")).toHaveLength(3);
    expect(
      element(screen.container, '[data-message="m1"] .chat__author-avatar .avatar'),
    ).toBeTruthy();
    expect(element(screen.container, '[data-message="m2"] .chat__author-avatar .bav')).toBeTruthy();
    expect(
      element(screen.container, '[data-message="m3"] .chat__author-avatar .avatar'),
    ).toBeTruthy();
    // An unknown author still names and times the Message, but invents no
    // portrait for a person the Space does not know.
    expect(screen.container.querySelector('[data-message="m4"] .chat__author-avatar')).toBeNull();
    expect(
      element(screen.container, '[data-message="m4"] .chat__author-line').textContent,
    ).toContain("Member");
    // The Bot portrait now sits outside the bubble instead of the author line.
    expect(
      screen.container.querySelector('[data-message="m2"] .chat__author-line .bav'),
    ).toBeNull();
  });

  it("shows one same-side Group summary with a known latest author and reply total", async () => {
    const root = message("Root", "user", "2026-01-01T09:00:00.000Z", "root");
    const ghost = message("Second root", "user", "2026-01-01T09:00:01.000Z", "ghost");
    const summary = (
      id: string,
      rootMessage: Message,
      latestAuthor: Message["author"],
      replyCount: number,
    ): ThreadSummary => ({
      thread: {
        id,
        chat: "g1",
        author: rootMessage.author,
        preview: rootMessage.text,
        created: rootMessage.at,
        created_seq: rootMessage.seq,
        reply_count: replyCount,
        latest: {
          author: latestAuthor,
          preview: "Latest reply",
          at: rootMessage.at,
          seq: "r1",
        },
        participants: [rootMessage.author, latestAuthor],
        last_activity: rootMessage.at,
        last_activity_seq: "r1",
      },
      status: "idle",
    });
    const summaryCommands = {
      command: vi.fn(async (name: string) => {
        if (name === "group_threads_list")
          return [
            summary("root", root, { kind: "bot", id: "b1" }, 2),
            summary("ghost", ghost, { kind: "user", id: "u-missing" }, 1),
          ];
        if (name === "task_list") return [];
        if (name === "conversation_read") return { messages: [], has_more: false };
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot],
      messages: [root, ghost],
      commands: summaryCommands,
      unreadThreads: {
        ghost: {
          thread: "ghost",
          root_preview: "Second root",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T09:00:01.000Z",
          latest_author: { kind: "user", id: "u-missing" },
          latest_preview: "Unread latest preview",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelectorAll(".group-thread-root")).toHaveLength(2),
    );
    const rootButton = element<HTMLButtonElement>(
      screen.container,
      '[data-message="root"] .group-thread-root',
    );
    expect(rootButton.getAttribute("aria-label")).toContain("2 replies · Open Thread: Root");
    expect(rootButton.querySelector(".group-thread-root__count")?.textContent).toBe("2 replies");
    expect(rootButton.querySelector(".group-thread-root__avatar .bav")).toBeTruthy();
    expect(rootButton.querySelector(".group-thread-root__preview")).toBeNull();
    expect(rootButton.textContent).not.toContain("Latest reply");
    expect(rootButton.textContent).not.toContain("New replies");
    const ghostButton = element<HTMLButtonElement>(
      screen.container,
      '[data-message="ghost"] .group-thread-root',
    );
    expect(ghostButton.getAttribute("aria-label")).toContain("New replies");
    expect(ghostButton.getAttribute("aria-label")).toContain("1 reply · Open Thread: Second root");
    expect(ghostButton.querySelector(".group-thread-root__count")?.textContent).toContain(
      "1 reply",
    );
    expect(ghostButton.querySelector(".group-thread-root__avatar")).toBeNull();
    expect(ghostButton.querySelector(".group-thread-root__preview")).toBeNull();
    expect(ghostButton.querySelector(".group-thread-root__new")).toBeNull();
    expect(ghostButton.querySelector(".group-thread-root__dot--unread")).toBeTruthy();
    expect(ghostButton.textContent).not.toContain("New replies");
    expect(ghostButton.textContent).not.toContain("Unread latest preview");
    flush(() => fireEvent.click(rootButton));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
  });

  it("keeps Group mention chips in the main Stream and literal inside a Thread", async () => {
    const root: Message = {
      ...message("@Scout and @Ghost", "user", "2026-01-01T09:00:00.000Z", "root"),
      mentions: ["b1", "u-missing"],
      all_bots: false,
    };
    const reply: Message = {
      ...message("@Scout in Thread", "user", "2026-01-01T09:01:00.000Z", "reply"),
      thread_id: "root",
      mentions: ["b1"],
    };
    const mentionCommands = {
      command: vi.fn(async (name: string) => {
        if (name === "conversation_read") return { messages: [reply], has_more: false };
        if (name === "group_threads_list" || name === "task_list") return [];
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot],
      messages: [root],
      commands: mentionCommands,
    });
    const text = element<HTMLElement>(screen.container, '[data-message="root"] .chat__text');
    expect(text.querySelectorAll(".group-mention-chip")).toHaveLength(1);
    expect(text.querySelector(".group-mention-chip")?.textContent).toBe("@Scout");
    expect(text.textContent).toBe("@Scout and @Ghost");

    flush(() => fireEvent.click(element(screen.container, '[data-message="root"] .chat__reply')));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
    await waitFor(() =>
      expect(screen.container.querySelector('.thread-view [data-message="reply"]')).toBeTruthy(),
    );
    const threadText = element<HTMLElement>(
      screen.container,
      '.thread-view [data-message="reply"] .chat__text',
    );
    expect(threadText.querySelector(".group-mention-chip")).toBeNull();
    expect(threadText.textContent).toBe("@Scout in Thread");
  });

  it("renders Markdown for the Bot and leaves the User's text literal", () => {
    const screen = view({
      messages: [
        message("**not bold**", "user", "2026-01-01T09:00:00.000Z", "m1"),
        message("# Plan\n\n- one\n\n`code`", "bot", "2026-01-01T09:00:01.000Z", "m2"),
      ],
    });

    const user = element<HTMLElement>(screen.container, '[data-message="m1"] .chat__text');
    expect(user.querySelector("strong")).toBeNull();
    expect(user.textContent).toContain("**not bold**");

    const bot = element<HTMLElement>(screen.container, '[data-message="m2"] .chat__text');
    expect(bot.className).toContain("chat__text--markdown");
    expect(bot.querySelector("h2")?.textContent).toBe("Plan");
    expect(bot.querySelector("li")?.textContent).toContain("one");
    expect(bot.querySelector(".md-inline-code")?.textContent).toBe("code");
  });

  it("draws a Question Card as the Message, without a second copy in a bubble", () => {
    // The Card renders the Message's own words, so a bubble above it would say
    // the same thing twice.
    const question = {
      question: "q1",
      answer: null,
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      expired: false,
      expires_at: null,
      closed: false,
      seq: "1",
    } satisfies QuestionView;
    const screen = view({
      questions: { q1: question },
      messages: [
        {
          ...message("Pick one", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          card: { kind: "question", question: "q1" },
        },
      ],
    });

    const row = element<HTMLElement>(screen.container, '[data-message="m1"]');
    expect(row.querySelector(".chat__bubble")).toBeNull();
    expect(element(row, "[data-question] h2").textContent).toBe("Pick one");

    // A File stays downloadable alongside the Question without repeating its text.
    const withFile = view({
      questions: { q1: question },
      messages: [
        {
          ...message("Pick one", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          file: "f1",
          card: { kind: "question", question: "q1" },
        },
      ],
    });
    const fileRow = element<HTMLElement>(withFile.container, '[data-message="m1"]');
    expect(element(fileRow, "a[download]").getAttribute("href")).toBe("/api/files/f1");
    expect(fileRow.querySelector(".chat__bubble")).toBeNull();
  });

  it("resets a long summary's fold when the reader moves through the stack", () => {
    const long = "x".repeat(300);
    const screen = view({
      approvals: [
        { ...firstUse, approval: "a1", action: "act1", summary: `shell: ${long}` },
        {
          ...secondUse,
          approval: "a2",
          action: "act2",
          tool: "shell",
          summary: `shell: second ${long}`,
        },
      ],
    });

    // Both cards have opaque long summaries with no intent, so their details
    // start open; the reader explicitly collapses the first one via the single
    // details toggle.
    const summary = () => element<HTMLPreElement>(screen.container, ".approval__summary");
    const toggle = () => screen.getByRole("button", { name: "Show less" });
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(toggle()));
    expect(screen.getByRole("button", { name: "View details" }).getAttribute("aria-expanded")).toBe(
      "false",
    );

    // The next card is a new card: its long command starts open instead of
    // inheriting the previous card's collapsed details.
    const next = screen.container.querySelectorAll<HTMLButtonElement>(".approval__stack button")[1];
    if (!next) throw new Error("no Next approval control in the view");
    flush(() => fireEvent.click(next));
    expect(summary().textContent).toContain("second");
    expect(screen.getByRole("button", { name: "Show less" }).getAttribute("aria-expanded")).toBe(
      "true",
    );
  });

  it("withholds Allow all when a stacked approval pins an HTTP Vault fill", () => {
    const httpFill: Approval = {
      ...firstUse,
      approval: "a-http-fill",
      action: "act-http-fill",
      tool: "browser_act",
      reason: "review",
      arguments: {
        actions: [{ kind: "fill_secret", target: "@e2", entry: "site-login", field: "password" }],
      },
      summary: 'browser_act: fill secret "site-login" (password) into @e2',
      http_fill_origin: "http://127.0.0.1:8080",
    };
    const ordinary = view({ approvals: [firstUse, secondUse] });
    expect(ordinary.getByRole("button", { name: "Allow all" })).toBeTruthy();
    ordinary.unmount();

    const blocked = view({ approvals: [firstUse, httpFill] });
    expect(blocked.queryByRole("button", { name: "Allow all" })).toBeNull();
  });

  it("keeps an answered approval at its place instead of the foot of the stream", () => {
    const screen = view({
      messages: [
        message("one", "user", "2026-01-01T09:00:00.000Z", "8"),
        message("two", "bot", "2026-01-01T09:00:02.000Z", "10"),
      ],
      // The card's own seq is its last event; the request cursor in the map
      // is what places it.
      approvals: [{ ...firstUse, decided: true, seq: "20" }],
      approvalSeqs: { a1: "9" },
    });

    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const order = [...stream.children]
      .filter((node) => node.classList.contains("chat-row") || node.classList.contains("approval"))
      .map((node) => (node.classList.contains("approval") ? "approval" : "row"));
    // The answered Card sits between the Messages that arrived before and
    // after it; later work cannot push it to the foot.
    expect(order).toEqual(["row", "approval", "row"]);
  });

  it("keeps a compaction marker in the stream", () => {
    const screen = view({
      messages: [
        {
          ...message("kept", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          compacted: true,
          compacted_summary: "the summary",
        },
      ],
    });

    const mark = element<HTMLButtonElement>(screen.container, ".chat__compacted");
    expect(mark.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(mark));
    expect(element(screen.container, ".chat__compacted-summary").textContent).toBe("the summary");
  });

  it("shows revoked Chat request cards without answer controls", () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      bot_name: "Scout",
      bot_usable: false,
    } as Chat;
    const question: QuestionView = {
      question: "q1",
      message: "m1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 1,
      index: 0,
      call: "ask",
      input: { text: "Pick one", options: ["One", "Two"] },
      decision: null,
      answer: null,
      expired: false,
      closed: false,
      expires_at: null,
      seq: "1",
    };
    const request: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "API_KEY",
      label: "Server key",
      purpose: "call the server",
      saved: false,
      declined: false,
    };
    const onDecide = vi.fn();
    const onDecideQuestion = vi.fn();
    const onSaveCredential = vi.fn();
    const onDeclineCredential = vi.fn();
    const screen = view({
      chat,
      approvals: [firstUse],
      questions: { q1: question },
      credentials: [request],
      messages: [
        {
          ...message("Pick one", "bot", "2026-01-01T09:00:00.000Z", "m1"),
          card: { kind: "question", question: "q1" },
        },
      ],
      onDecide,
      onDecideQuestion,
      onSaveCredential,
      onDeclineCredential,
    });

    expect(element(screen.container, "[data-approval] .approval__fact").textContent).toBe(
      "Run command",
    );
    expect(element(screen.container, "[data-question] h2").textContent).toBe("Pick one");
    expect(element(screen.container, "[data-request] .credential__purpose").textContent).toBe(
      "call the server",
    );
    expect(
      screen.container.querySelectorAll(
        "[data-approval] .approval__actions button, [data-approval] .approval__settings, [data-question] button, [data-request] button",
      ),
    ).toHaveLength(0);
    expect(onDecide).not.toHaveBeenCalled();
    expect(onDecideQuestion).not.toHaveBeenCalled();
    expect(onSaveCredential).not.toHaveBeenCalled();
    expect(onDeclineCredential).not.toHaveBeenCalled();
  });

  it("names the Bot that asked when a Group Card comes from another member", () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [
        { member: { kind: "user", id: "u1" } },
        { member: { kind: "bot", id: "b1" } },
        { member: { kind: "bot", id: "b2" } },
      ],
      status: "idle",
      active_runs: [],
    };
    const quill = { ...bot, id: "b2", name: "Quill" } as Bot;
    const request: VaultRequest = {
      request: "v1",
      run: "r2",
      chat: "g1",
      bot: "b2",
      kind: "secret",
      name: "deploy-key",
      label: "Deploy key",
      purpose: "Deploy the site.",
      saved: false,
      declined: false,
    };
    const screen = view({ group, bots: [bot, quill], credentials: [request] });

    // The Chat's own Bot is Scout, but the Card belongs to Quill and says so.
    const meta = element(screen.container, "[data-request] .credential__meta").textContent;
    expect(meta).toContain("Quill");
    expect(meta).toContain("Opens a secure form");
  });

  it("places credential Cards chronologically among Messages by request cursor", () => {
    const first: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "amazon-login",
      label: "Sign in to Amazon",
      purpose: "Enter your email.",
      saved: true,
      declined: false,
      seq: "12",
    };
    const second: VaultRequest = {
      request: "v2",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "once-code",
      label: "Amazon verification code",
      purpose: "Enter the code sent to your phone.",
      ephemeral_only: true,
      saved: false,
      declined: false,
      seq: "15",
    };
    const screen = view({
      messages: [
        message("Sign in to Amazon", "user", "2026-01-01T09:00:00.000Z", "8"),
        message("Got your email, now enter the code.", "bot", "2026-01-01T09:00:02.000Z", "14"),
      ],
      credentials: [first, second],
      credentialSeqs: { v1: "10", v2: "15" },
    });

    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const order = [...stream.children]
      .filter(
        (node) => node.classList.contains("chat-row") || node.classList.contains("credential"),
      )
      .map((node) =>
        node.classList.contains("credential")
          ? `credential:${node.getAttribute("data-request")}`
          : "row",
      );
    expect(order).toEqual(["row", "credential:v1", "row", "credential:v2"]);
  });

  it("keeps an open Credential modal and typed draft when a new Message moves the Card chronologically", () => {
    const waiting: VaultRequest = {
      request: "v-open",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "once-1234567890ab",
      label: "Amazon verification code",
      purpose: "Enter the SMS code.",
      ephemeral_only: true,
      schema: {
        type: "object",
        fields: [
          {
            key: "code",
            title: "Verification code",
            type: "string",
            format: "one_time_code",
            "x-secret": true,
          },
        ],
        required: ["code"],
      },
      saved: false,
      declined: false,
      seq: "10",
    };
    const [messages, setMessages] = createSignal<Message[]>([
      message("Enter the code", "bot", "2026-01-01T09:00:00.000Z", "8"),
    ]);
    const screen = view({
      messages,
      credentials: [waiting],
      credentialSeqs: { "v-open": "10" },
    });

    // Open the modal while the waiting Card sits in the trailing section.
    const openBtn = element<HTMLButtonElement>(screen.container, '[data-request="v-open"] button');
    flush(() => fireEvent.click(openBtn));

    const input = document.querySelector<HTMLInputElement>(
      '.credential-dialog input[name="credential-v-open-code"]',
    );
    expect(input).not.toBeNull();
    flush(() => fireEvent.input(input as HTMLInputElement, { target: { value: "482" } }));
    expect(input?.value).toBe("482");

    // A newer Message arrives (seq 20 > card seq 10), moving the inline Card
    // from cardsTrailing() into cardsBefore(at). The open modal must stay
    // mounted with the User's partial draft untouched.
    flush(() =>
      setMessages((current) => [
        ...current,
        message("Still waiting on you.", "user", "2026-01-01T09:00:10.000Z", "20"),
      ]),
    );
    const sameInput = document.querySelector<HTMLInputElement>(
      '.credential-dialog input[name="credential-v-open-code"]',
    );
    expect(sameInput).toBe(input);
    expect(sameInput?.value).toBe("482");

    // Clean up the Portal dialog for subsequent tests.
    const closeBtn = document.querySelector<HTMLButtonElement>(".credential-dialog .dialog__close");
    if (closeBtn) flush(() => fireEvent.click(closeBtn));
  });

  it("keeps an answered card's outcome and shows an ended offer as expired", () => {
    const screen = view({
      approvals: [
        { ...firstUse, decided: true },
        { ...secondUse, decided: false },
        { ...firstUse, expired: true },
      ],
    });

    expect(texts(screen.container, ".approval__outcome")).toEqual([
      "Action approved",
      "Action denied",
      "Approval expired",
    ]);
    // No waiting card is left, so no actions are offered anywhere.
    expect(screen.container.querySelectorAll(".approval__actions")).toHaveLength(0);
  });

  it("keeps a finished action in the inline panel, not in the live line", () => {
    const screen = view({
      messages: [message("please work", "user", "2026-01-01T09:00:00.000Z", "m1")],
      status: "working",
      busy: true,
      activity: {
        run: "r1",
        step: 2,
        actions: [
          {
            step: 1,
            action: "act1",
            tool: "shell",
            status: "succeeded",
            error: null,
            image: null,
          },
        ],
        plan: [],
        files: [],
        error: null,
        usage: null,
      },
    });

    const row = element(screen.container, ".activity");
    // The Chat header names the Bot; the row names the Run's state instead of
    // repeating the Bot's identity.
    expect(row.textContent).not.toContain("Scout");
    expect(element(screen.container, ".activity__title").textContent).toBe(
      "Shell command · Thinking next…",
    );
    expect(screen.container.querySelector(".activity__panel")).toBeNull();
    const disclosure = element<HTMLButtonElement>(screen.container, ".activity__head");
    expect(disclosure.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(disclosure));
    expect(screen.container.querySelector(".activity__panel")).toBeTruthy();
    expect(screen.queryByRole("dialog", { name: "Run details" })).toBeNull();
    expect(row.textContent).toContain("Shell command");
    expect(element(screen.container, ".activity__mark").getAttribute("aria-label")).toBe(
      "Succeeded",
    );
  });

  it("opens an empty Chat with its greeting, icon-led prompts and a draft-only focus", () => {
    const onSend = vi.fn<ChatViewProps["onSend"]>();
    const screen = view({ onSend });
    expect(element(screen.container, ".chat__empty-avatar .bav")).toBeTruthy();
    expect(element(screen.container, ".chat__empty h2").textContent).toBe("Hi, I'm Scout");
    expect(element(screen.container, ".chat__empty-greeting").textContent).toBe(
      "What would you like me to help with today?",
    );
    const prompts = [
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ];
    const labels = () =>
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      );
    expect(labels()).toEqual(prompts);
    expect(labels().join(" ")).not.toContain("Create a research assistant");
    // Each row leads with a kind icon and ends with the diagonal arrow; the
    // whole row is one button whose accessible name is just its sentence.
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-icon use")].map((node) =>
        node.getAttribute("href"),
      ),
    ).toEqual(["/sprite.svg#i-edit", "/sprite.svg#i-sparkles", "/sprite.svg#i-calendar"]);
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-arrow use")].map((node) =>
        node.getAttribute("href"),
      ),
    ).toEqual([
      "/sprite.svg#i-arrow-up-right",
      "/sprite.svg#i-arrow-up-right",
      "/sprite.svg#i-arrow-up-right",
    ]);
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-text")].map(
        (node) => node.textContent,
      ),
    ).toEqual(prompts);
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My unfinished message" } }));
    expect(screen.container.querySelector(".chat__empty button")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    flush(() => fireEvent.click(screen.getByRole("button", { name: prompts[0] })));
    expect(input.value).toBe(prompts[0]);
    expect(document.activeElement).toBe(input);
    expect(onSend).not.toHaveBeenCalled();
  });

  it("shows privacy reassurance on a shared Bot's empty Chat and skipped recommended plugins after import", () => {
    const shared = view({
      bot: { ...bot, owner: "u2" },
      users: [
        { id: "u1", display_name: "Me", role: "member", authenticator: false },
        { id: "u2", display_name: "Ada", role: "owner", authenticator: false },
      ],
    });
    expect(shared.container.querySelector("[data-shared-bot-privacy]")?.textContent).toContain(
      "Shared by Ada · Your conversation is private to you.",
    );
    expect(shared.container.querySelector("[data-imported-skipped-plugins]")).toBeNull();
    cleanup();

    const sharedUnknownOwner = view({
      bot: { ...bot, owner: "u9" },
      users: [{ id: "u1", display_name: "Me", role: "member", authenticator: false }],
    });
    expect(
      sharedUnknownOwner.container.querySelector("[data-shared-bot-privacy]")?.textContent,
    ).toContain("Your conversation is private to you.");
    cleanup();

    const imported = view({
      skippedTemplatePlugins: ["Office", "Mail"],
    });
    expect(imported.container.querySelector("[data-shared-bot-privacy]")).toBeNull();
    expect(imported.container.querySelector("[data-imported-skipped-plugins]")?.textContent).toBe(
      "This template also recommends Office, Mail. Ask a Space Admin to enable them if needed.",
    );
  });

  it("shows a template Bot's starter prompts without a Model or a suggestion command", async () => {
    const command = vi.fn(async () => ({}));
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const [providers, setProviders] = createSignal<Provider[]>([]);
    const prompts = ["Compare two headphones.", "Check prices daily."];
    const screen = view({
      bot: { ...bot, starter_prompts: prompts },
      models,
      providers,
      commands: { command } as unknown as Commands,
    });
    const labels = () =>
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      );

    // The Model list has not loaded, and then the Space has no default Model:
    // the template's own prompts stay in place without onboarding or a request.
    expect(labels()).toEqual(prompts);
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion-icon use")].map((node) =>
        node.getAttribute("href"),
      ),
    ).toEqual(["/sprite.svg#i-message", "/sprite.svg#i-book"]);
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    flush(() => setModels([]));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull(),
    );
    expect(labels()).toEqual(prompts);
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.click(screen.getByRole("button", { name: prompts[0] })));
    expect(input.value).toBe(prompts[0]);
  });

  it("keeps the composer and its draft when the first Model disappears", async () => {
    const [models, setModels] = createSignal<Model[] | undefined>(modelChoices);
    const [providers, setProviders] = createSignal<Provider[]>(modelProviders);
    const screen = view({ models, providers });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Keep this draft" } }));
    expect(input.value).toBe("Keep this draft");
    flush(() => {
      setProviders([]);
      setModels([]);
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    // Losing the Model must not discard an existing draft.
    expect(element<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe(
      "Keep this draft",
    );
  });

  it("can still check an unconfirmed first Message after losing Model access", async () => {
    const [connected, setConnected] = createSignal(true);
    const refresh = vi.fn(async () => {});
    const { container } = view({
      models: () => (connected() ? modelChoices : []),
      providers: () => (connected() ? modelProviders : []),
      onSend: async () => "unknown",
      onRefreshConversation: refresh,
    });
    const input = element<HTMLTextAreaElement>(container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Check the invitation" } }));
    fireEvent.submit(element<HTMLFormElement>(container, ".composer"));
    await waitFor(() => expect(container.querySelector(".composer__check")).toBeTruthy());
    expect(input.value).toBe("");
    flush(() => setConnected(false));
    await waitFor(() =>
      expect(container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(container, ".composer__check"));
    expect(refresh).toHaveBeenCalledOnce();
  });

  it("keeps the Model onboarding path for an empty Chat whose Bot has no starter prompts", async () => {
    const command = vi.fn(async () => ({}));
    const screen = view({
      bot: { ...bot, starter_prompts: [] },
      models: [],
      providers: [],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    expect(screen.container.querySelector(".chat__suggestion")).toBeNull();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());
  });

  it("clears template prompts on drafts and messages and follows Bot changes", async () => {
    const command = vi.fn(async (name: string) =>
      name === "chat_suggestions"
        ? { suggestions: ["Model one", "Model two", "Model three"], from_model: true }
        : {},
    );
    const starterBot = { ...bot, starter_prompts: ["Template one", "Template two"] };
    const plainBot = { ...bot, starter_prompts: [] };
    const [activeBot, setActiveBot] = createSignal<Bot>(starterBot);
    const [messages, setMessages] = createSignal<Message[]>([]);
    const screen = view({
      bot: activeBot,
      messages,
      commands: { command } as unknown as Commands,
    });
    const labels = () =>
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      );
    expect(labels()).toEqual(["Template one", "Template two"]);
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My draft" } }));
    expect(screen.container.querySelector(".chat__suggestion")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(labels()).toEqual(["Template one", "Template two"]);

    flush(() => setMessages([message("Earlier", "user", "2026-01-01T00:00:00.000Z", "m1")]));
    await waitFor(() => expect(screen.container.textContent).toContain("Earlier"));
    expect(screen.container.querySelector(".chat__suggestion")).toBeNull();
    flush(() => setMessages([]));
    await waitFor(() => expect(labels()).toEqual(["Template one", "Template two"]));

    flush(() => setActiveBot(plainBot));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    await waitFor(() => expect(labels()).toEqual(["Model one", "Model two", "Model three"]));

    const calls = command.mock.calls.filter(([name]) => name === "chat_suggestions").length;
    flush(() => setActiveBot(starterBot));
    await waitFor(() => expect(labels()).toEqual(["Template one", "Template two"]));
    expect(command.mock.calls.filter(([name]) => name === "chat_suggestions")).toHaveLength(calls);
  });

  it("opens the empty chat at once and discards suggestions that arrive after a draft", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const screen = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    const staticPrompts = [
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ];
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    // The composer is live before the Model answers.
    flush(() => fireEvent.input(input, { target: { value: "My unfinished message" } }));
    expect(input.value).toBe("My unfinished message");
    resolveAnswer({
      suggestions: ["Dynamic one", "Dynamic two", "Dynamic three"],
      from_model: true,
    });
    await Promise.resolve();
    await Promise.resolve();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeNull();
  });

  it("fades in model suggestions without stealing focus, and fills the composer without sending", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const onSend = vi.fn<ChatViewProps["onSend"]>();
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const screen = view({
      onSend,
      models: modelChoices,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    const before = document.activeElement;
    resolveAnswer({
      suggestions: ["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"],
      from_model: true,
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Plan the launch checklist" })).toBeTruthy(),
    );
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
    expect(document.activeElement).toBe(before);
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Plan the launch checklist" })));
    expect(input.value).toBe("Plan the launch checklist");
    expect(document.activeElement).toBe(input);
    expect(onSend).not.toHaveBeenCalled();
  });

  it("keeps live suggestions across a Bot refresh and reconnect without resending", async () => {
    const [currentBot, setBot] = createSignal<Bot | null>({ ...bot });
    const [revision, setRevision] = createSignal(1);
    const command = vi.fn(async (name: string) => {
      if (name === "chat_suggestions") {
        return {
          suggestions: [
            "Plan the launch checklist",
            "Tidy the local files",
            "Set a weekly check-in",
          ],
          from_model: true,
        };
      }
      return {};
    });
    const transport = {
      command,
      connectionRevision: () => revision(),
      supportsChatSuggestions: () => true,
    } as unknown as Commands;
    const screen = view({
      bot: currentBot,
      models: modelChoices,
      providers: modelProviders,
      commands: transport,
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Plan the launch checklist" })).toBeTruthy(),
    );
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
    const calls = () => command.mock.calls.filter(([name]) => name === "chat_suggestions").length;
    expect(calls()).toBe(1);

    // A refreshed Bot reference and a WS reconnect with the same answer must
    // not flash the static copy back, drop the draft, or ask the Model again.
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My unfinished message" } }));
    flush(() => setBot({ ...bot, name: "Scout", description: "refreshed" }));
    flush(() => setRevision(2));
    await Promise.resolve();
    await Promise.resolve();
    expect(calls()).toBe(1);
    expect(input.value).toBe("My unfinished message");
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"]);
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeTruthy();
  });

  it("keeps focus on the suggestion row when model suggestions replace the static copy", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const screen = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    const firstStatic = screen.getByRole<HTMLButtonElement>("button", {
      name: "Help me pick the one thing to finish today.",
    });
    firstStatic.focus();
    expect(document.activeElement).toBe(firstStatic);
    resolveAnswer({
      suggestions: ["Plan the launch checklist", "Tidy the local files", "Set a weekly check-in"],
      from_model: true,
    });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Plan the launch checklist" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(document.activeElement?.textContent).toContain("Plan the launch checklist"),
    );
  });

  it("keeps the static prompts when suggestions fail or are not model answers", async () => {
    const staticPrompts = [
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ];
    const rejected = vi.fn(async (name: string) => {
      if (name === "chat_suggestions") throw new Error("offline");
      return {};
    });
    const first = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command: rejected } as unknown as Commands,
    });
    await waitFor(() => expect(rejected).toHaveBeenCalled());
    await Promise.resolve();
    expect(
      [...first.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    expect(first.container.querySelector(".chat__suggestions--live")).toBeNull();
    cleanup();

    const fallback = vi.fn(async (name: string) =>
      name === "chat_suggestions"
        ? { suggestions: ["Server fallback one", "Server fallback two", "Server fallback three"] }
        : {},
    );
    const second = view({
      models: modelChoices,
      providers: modelProviders,
      commands: { command: fallback } as unknown as Commands,
    });
    await waitFor(() => expect(fallback).toHaveBeenCalled());
    await Promise.resolve();
    expect(
      [...second.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual(staticPrompts);
    expect(second.container.querySelector(".chat__suggestions--live")).toBeNull();
  });

  it("waits for a loaded Model list and a Space that speaks the command", async () => {
    const command = vi.fn(async () => ({}));
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const [revision, setRevision] = createSignal(0);
    const transport = {
      command,
      connectionRevision: () => revision(),
      supportsChatSuggestions: () => revision() >= 1,
    } as unknown as Commands;
    view({ models, providers: modelProviders, commands: transport });

    // No Model list yet and no accepted hello: nothing is asked.
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());
    flush(() => setModels(modelChoices));
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());

    // A greeting at the compatible protocol makes the request leave at once.
    flush(() => setRevision(1));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
  });

  it("skips suggestions for an empty chat that already holds a draft", async () => {
    const command = vi.fn(async () => ({}));
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const screen = view({
      models,
      providers: modelProviders,
      commands: { command } as unknown as Commands,
    });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "My draft" } }));
    flush(() => setModels(modelChoices));
    await Promise.resolve();
    await Promise.resolve();
    expect(command).not.toHaveBeenCalledWith("chat_suggestions", expect.anything());
  });

  it("keeps a draft and focus through late suggestions, a Model readback, and a reconnect", async () => {
    let resolveAnswer: (value: unknown) => void = () => undefined;
    const command = vi.fn((name: string) => {
      if (name === "chat_suggestions") {
        return new Promise((resolve) => {
          resolveAnswer = resolve;
        });
      }
      return Promise.resolve({});
    });
    const [models, setModels] = createSignal<Model[] | undefined>(undefined);
    const [revision, setRevision] = createSignal(0);
    const transport = {
      command,
      connectionRevision: () => revision(),
      supportsChatSuggestions: () => revision() >= 1,
    } as unknown as Commands;
    const screen = view({ models, providers: modelProviders, commands: transport });
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    // The Model list reads back and the connection greets; only then may the
    // one suggestion request leave.
    flush(() => setModels(modelChoices));
    flush(() => setRevision(1));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("chat_suggestions", { bot: "b1", locale: "en" }),
    );
    input.focus();
    flush(() => fireEvent.input(input, { target: { value: "My draft stays" } }));
    // A reconnect while the answer is in flight must not ask again, replace
    // the draft, or pull focus away from the composer.
    flush(() => setRevision(2));
    resolveAnswer({
      suggestions: ["Late one", "Late two", "Late three"],
      from_model: true,
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(input.value).toBe("My draft stays");
    expect(document.activeElement).toBe(input);
    expect(screen.container.querySelector(".chat__suggestions--live")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    expect(
      [...screen.container.querySelectorAll(".chat__suggestion")].map((node) =>
        node.textContent?.trim(),
      ),
    ).toEqual([
      "Help me pick the one thing to finish today.",
      "Tell me what you can do best for me now.",
      "Break this week into steps and follow up.",
    ]);
    expect(command.mock.calls.filter(([name]) => name === "chat_suggestions")).toHaveLength(1);
  });

  it("keeps the welcome panel out of a loading Chat and out of a Chat with history", () => {
    const loading = view({ conversationLoaded: false });
    expect(loading.container.querySelector(".chat__stream--loading")).toBeTruthy();
    expect(loading.container.querySelector(".chat__empty-greeting")).toBeNull();
    expect(loading.container.querySelector(".chat__empty-ready")).toBeNull();
    expect(loading.container.querySelectorAll(".chat__suggestion")).toHaveLength(0);
    cleanup();

    const history = view({
      messages: [message("Earlier note", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    expect(history.container.querySelector(".chat__empty")).toBeNull();
    expect(history.container.querySelector(".chat__empty-greeting")).toBeNull();
    expect(history.container.querySelector(".chat__suggestion")).toBeNull();
    expect(history.container.textContent).toContain("Earlier note");
  });

  it("recovers at the foot of existing history instead of showing the welcome screen", async () => {
    const [models, setModels] = createSignal<Model[]>([]);
    const [providers, setProviders] = createSignal<Provider[]>([]);
    const screen = view({
      bot: { ...bot, model: null },
      models,
      providers,
      messages: [message("Earlier note", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-chat-onboarding="needs_setup"]')).toBeTruthy(),
    );
    // The missing Model waits inline under the history; the first-run
    // welcome card, its avatar, and the empty block stay out of the stream.
    expect(screen.container.querySelector(".chat-onboarding--inline")).toBeTruthy();
    expect(screen.container.querySelector(".chat-onboarding--empty")).toBeNull();
    expect(screen.container.querySelector(".chat-welcome__avatar")).toBeNull();
    expect(element(screen.container, ".chat-welcome__title").textContent).toBe(
      "Model not ready yet",
    );
    expect(element(screen.container, ".chat-welcome__copy").textContent).toContain(
      "Connect a model and we can start chatting.",
    );
    expect(screen.container.querySelector(".chat__empty")).toBeNull();
    // Another client connects a Space Provider with a default Model.
    flush(() => {
      setProviders(modelProviders);
      setModels(modelChoices);
    });
    await waitFor(() =>
      expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull(),
    );
    expect(element(screen.container, ".chat-onboarding__ready-note").textContent).toBe(
      "Model is ready — you can continue chatting.",
    );
    expect(screen.container.querySelector(".chat__empty")).toBeNull();
    expect(screen.container.textContent).toContain("Earlier note");
  });

  // A Chat the reader opens at a named Message holds at that Message: the
  // newest reply does not pull the stream to the foot underneath them.
  it("holds at the Message it was opened at until the reader sends", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const [focusMessage, setFocusMessage] = createSignal<string | null>(null);
    const [draft, setDraft] = createSignal("");
    const [edits, _setEdits] = createSignal(0);
    const scrolled: (string | null)[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
      scrolled.push(this.getAttribute("data-message"));
    };
    try {
      const screen = render(() => {
        const ports = chatPortsFromFlat({
          conversationId: "h1",
          conversationLoaded: true,
          account: account,
          users: [],
          commands: commands,
          pageEvents: 0,
          bot: bot,
          models: modelChoices,
          providers: modelProviders,
          computer: computer,
          get messages() {
            return messages();
          },
          files: {},
          approvals: [],
          credentials: [],
          questions: {},
          decidingQuestion: null,
          answering: null,
          submitting: false,
          status: "idle",
          inFlightMode: "steer",
          queue: null,
          busy: false,
          canStop: false,
          stopping: false,
          onStop: () => undefined,
          activity: null,
          stopped: null,
          focus: null,
          get focusMessage() {
            return focusMessage();
          },
          onFocused: () => setFocusMessage(null),
          deciding: null,
          error: null,
          onSaveCredential: () => undefined,
          onGrantCredential: () => undefined,
          onDeclineCredential: () => undefined,
          onDecide: () => undefined,
          onDecideQuestion: () => undefined,
          onAllowAll: () => undefined,
          onBack: () => undefined,
          onBot: () => undefined,
          screenOpen: false,
          onScreenToggle: () => undefined,
          waiting: null,
          waitingRun: null,
          claim: false,
          onClaimed: () => undefined,
          controlRequestPending: false,
          onControlRequest: () => undefined,
          get draft() {
            return draft();
          },
          get edits() {
            return edits();
          },
          onDraft: (text: string) => setDraft(text),
          onEdit: (text: string) => setDraft(text),
          onSend: async () => "sent",
        });
        return <ChatView {...ports} />;
      });
      const stream = element<HTMLElement>(screen.container, ".chat__stream");
      Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });

      // The Chat opens at the newest Message.
      await waitFor(() => expect(stream.scrollTop).toBe(1000));

      // A Message the page opens the Chat at takes the scroll and holds it.
      setFocusMessage("m1");
      await waitFor(() => expect(scrolled).toContain("m1"));
      stream.scrollTop = 300;
      setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
      // Solid flushes the update and the stream's own scroll on deferred turns.
      // Drain both before reading where the stream sits, so a missing guard is
      // caught rather than read a moment before the foot-scroll lands.
      await new Promise((resolve) => setTimeout(resolve, 0));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(stream.scrollTop).toBe(300);

      // Sending joins the conversation at the foot again.
      flush(() =>
        fireEvent.input(element(screen.container, ".composer__input"), {
          target: { value: "hello" },
        }),
      );
      fireEvent.submit(element(screen.container, ".composer"));
      await waitFor(() => expect(draft()).toBe(""));
      setMessages((sent) => [...sent, message("fourth", "bot", "2026-01-01T00:03:00.000Z", "m4")]);
      await waitFor(() => expect(stream.scrollTop).toBe(1000));
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
  });

  it("follows new Messages only while the reader is at the foot", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const screen = render(() => {
      const ports = chatPortsFromFlat({
        conversationId: "h1",
        conversationLoaded: true,
        account: account,
        users: [],
        commands: commands,
        pageEvents: 0,
        bot: bot,
        models: modelChoices,
        providers: modelProviders,
        computer: computer,
        get messages() {
          return messages();
        },
        files: {},
        approvals: [],
        credentials: [],
        questions: {},
        decidingQuestion: null,
        answering: null,
        submitting: false,
        status: "idle",
        inFlightMode: "steer",
        queue: null,
        busy: false,
        canStop: false,
        stopping: false,
        onStop: () => undefined,
        activity: null,
        stopped: null,
        focus: null,
        get focusMessage() {
          return null;
        },
        onFocused: () => undefined,
        deciding: null,
        error: null,
        onSaveCredential: () => undefined,
        onGrantCredential: () => undefined,
        onDeclineCredential: () => undefined,
        onDecide: () => undefined,
        onDecideQuestion: () => undefined,
        onAllowAll: () => undefined,
        onBack: () => undefined,
        onBot: () => undefined,
        screenOpen: false,
        onScreenToggle: () => undefined,
        waiting: null,
        waitingRun: null,
        claim: false,
        onClaimed: () => undefined,
        controlRequestPending: false,
        onControlRequest: () => undefined,
        draft: "",
        get edits() {
          return 0;
        },
        onDraft: () => undefined,
        onEdit: () => undefined,
        onSend: async () => "sent",
      });
      return <ChatView {...ports} />;
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));

    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);

    stream.scrollTop = 600;
    fireEvent.scroll(stream);
    setMessages((held) => [...held, message("fourth", "bot", "2026-01-01T00:03:00.000Z", "m4")]);
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("offers one latest entry away from the foot and turns it into new messages without moving", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const screen = view({ messages });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    expect(screen.container.querySelector("[data-chat-return]")).toBeNull();

    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    await waitFor(() =>
      expect(element(screen.container, '[data-chat-return="latest"]').textContent).toContain(
        "Back to latest",
      ),
    );
    expect(
      element(screen.container, '[data-chat-return="latest"]').getAttribute("aria-label"),
    ).toBe("Back to latest");

    setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
    await waitFor(() =>
      expect(element(screen.container, '[data-chat-return="new"]').textContent).toContain(
        "New messages",
      ),
    );
    const entry = element<HTMLButtonElement>(screen.container, '[data-chat-return="new"]');
    expect(entry.getAttribute("data-chat-return-state")).toBe("new");
    expect(entry.getAttribute("aria-label")).toBe("New messages — back to latest");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);

    flush(() => fireEvent.click(entry));
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    await waitFor(() => expect(screen.container.querySelector("[data-chat-return]")).toBeNull());
    setMessages((held) => [...held, message("fourth", "bot", "2026-01-01T00:03:00.000Z", "m4")]);
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("does not count an older page or a height change as new messages", async () => {
    const [messages, setMessages] = createSignal([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
    ]);
    const screen = view({ messages });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    await waitFor(() =>
      expect(element(screen.container, '[data-chat-return="latest"]')).toBeTruthy(),
    );

    // Loading an older page prepends a Message; the latest Message is the same.
    setMessages((held) => [message("older", "user", "2025-12-31T23:00:00.000Z", "m0"), ...held]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(element(screen.container, "[data-chat-return]").getAttribute("data-chat-return")).toBe(
      "latest",
    );
    expect(stream.scrollTop).toBe(300);

    // An image loading changes the content height but is not a new Message or
    // a reason to drag the reader.
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1400 });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);
    expect(element(screen.container, "[data-chat-return]").getAttribute("data-chat-return")).toBe(
      "latest",
    );

    // Near the foot the entry retracts and new Messages follow again.
    stream.scrollTop = 990;
    fireEvent.scroll(stream);
    await waitFor(() => expect(screen.container.querySelector("[data-chat-return]")).toBeNull());
    setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
    await waitFor(() => expect(stream.scrollTop).toBe(1400));
  });

  it("locates a folded document row and returns to the first place after folding only auto-opened groups", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4", "g1", "g2", "g3", "g4"]);
    const [messages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"], { run: "r1" }),
      docMessage("m3", "3", ["g1", "g2", "g3", "g4"], {
        run: "r2",
        at: "2026-01-01T00:02:00.000Z",
      }),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() =>
      expect(screen.container.querySelectorAll(".message-docs__head")).toHaveLength(2),
    );
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1600,
      clientHeight: 400,
      tops: { m1: 320, m2: 520, m3: 1100 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    const input = element<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Keep my draft" } }));
    const heads = Array.from(
      screen.container.querySelectorAll<HTMLButtonElement>(".message-docs__head"),
    );
    // The reader manually opens the second group before locating anything.
    flush(() => fireEvent.click(heads[1]!, { detail: 1 }));
    await waitFor(() => expect(heads[1]!.getAttribute("aria-expanded")).toBe("true"));

    const scrolled: Element[] = [];
    const restore = mockScrollIntoView((target) => {
      scrolled.push(target);
      layout.scrollTop = 700;
    });
    try {
      flush(() =>
        setLocate({ request: 1, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() => {
        const row = screen.container.querySelector<HTMLElement>(
          '[data-file="f3"][data-source-message="m2"]',
        );
        expect(row?.getAttribute("data-located")).toBe("true");
      });
      const row = element<HTMLElement>(
        screen.container,
        '[data-file="f3"][data-source-message="m2"]',
      );
      expect(row.hidden).toBe(false);
      expect(row.getAttribute("data-locate-highlight")).toBe("true");
      expect(row.contains(document.activeElement)).toBe(true);
      expect(heads[0]!.getAttribute("aria-expanded")).toBe("true");
      expect(element(screen.container, '[data-chat-return="previous"]').textContent).toContain(
        "Back to where I was",
      );
      expect(scrolled.at(-1)).toBe(row);

      // A second locate keeps the first return point.
      flush(() =>
        setLocate({ request: 2, chatId: "h1", kind: "file", messageId: "m2", fileId: "f4" }),
      );
      await waitFor(() =>
        expect(
          element<HTMLElement>(
            screen.container,
            '[data-file="f4"][data-source-message="m2"]',
          ).getAttribute("data-located"),
        ).toBe("true"),
      );

      // The layout reflows before the return. The original Message and its
      // offset still place the reader, not the old absolute scrollTop.
      layout.tops.m1 = 360;
      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(340));
      await waitFor(() =>
        expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull(),
      );
      await waitFor(() => expect(heads[0]!.getAttribute("aria-expanded")).toBe("false"));
      expect(heads[1]!.getAttribute("aria-expanded")).toBe("true");
      await waitFor(() => expect(row.hidden).toBe(true));
      expect(document.activeElement).toBe(element(screen.container, 'article[data-message="m1"]'));
      expect(input.value).toBe("Keep my draft");
    } finally {
      restore();
    }
  });

  it("returns to the foot and follows when the reader was at the foot", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [messages, setMessages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"]),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() => expect(screen.container.querySelector(".message-docs__head")).toBeTruthy());
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 1200,
      scrollHeight: 1200,
      clientHeight: 400,
      tops: { m1: 900, m2: 1000 },
    };
    installStreamLayout(stream, layout);
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 400;
    });
    try {
      flush(() =>
        setLocate({ request: 3, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() =>
        expect(
          element<HTMLElement>(screen.container, '[data-file="f3"]').getAttribute("data-located"),
        ).toBe("true"),
      );
      expect(element(screen.container, '[data-chat-return="previous"]')).toBeTruthy();
      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(1200));
      await waitFor(() =>
        expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull(),
      );
      layout.scrollHeight = 1400;
      setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
      await waitFor(() => expect(layout.scrollTop).toBe(1400));
      expect(screen.container.querySelector("[data-chat-return]")).toBeNull();
    } finally {
      restore();
    }
  });

  it("keeps one action when new messages arrive with a return point, and keeps the news after returning", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [messages, setMessages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"]),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() => expect(screen.container.querySelector(".message-docs__head")).toBeTruthy());
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1600,
      clientHeight: 400,
      tops: { m1: 320, m2: 520 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 700;
    });
    try {
      flush(() =>
        setLocate({ request: 4, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() =>
        expect(element(screen.container, '[data-chat-return="previous"]')).toBeTruthy(),
      );
      setMessages((held) => [...held, message("third", "bot", "2026-01-01T00:02:00.000Z", "m3")]);
      await waitFor(() =>
        expect(screen.container.querySelector('[data-chat-return-state="new"]')).toBeTruthy(),
      );
      const entries = screen.container.querySelectorAll("[data-chat-return]");
      expect(entries).toHaveLength(1);
      expect(entries[0]!.getAttribute("data-chat-return")).toBe("previous");
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(layout.scrollTop).toBe(700);

      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() =>
        expect(element(screen.container, '[data-chat-return="new"]').textContent).toContain(
          "New messages",
        ),
      );
      await waitFor(() => expect(layout.scrollTop).toBe(300));
    } finally {
      restore();
    }
  });

  it("keeps the reading place when the anchor or target is gone", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [messages, setMessages] = createSignal<Message[]>([
      message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
      docMessage("m2", "2", ["f1", "f2", "f3", "f4"]),
      message("later", "bot", "2026-01-01T00:02:00.000Z", "m3"),
    ]);
    const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
    const screen = view({
      messages,
      files,
      locate,
      onLocateHandled: (request) =>
        setLocate((current) => (current?.request === request ? null : current)),
    });
    await waitFor(() => expect(screen.container.querySelector(".message-docs__head")).toBeTruthy());
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    const layout: StreamLayout = {
      scrollTop: 300,
      scrollHeight: 1600,
      clientHeight: 400,
      tops: { m1: 320, m2: 520, m3: 1200 },
    };
    installStreamLayout(stream, layout);
    fireEvent.scroll(stream);
    const restore = mockScrollIntoView(() => {
      layout.scrollTop = 700;
    });
    try {
      // A locate request for another Chat is dropped without touching the view.
      flush(() =>
        setLocate({ request: 5, chatId: "h2", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(layout.scrollTop).toBe(300);
      expect(screen.container.querySelector("[data-located]")).toBeNull();
      expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull();

      // A target that disappeared from the loaded Messages changes nothing.
      flush(() =>
        setLocate({ request: 6, chatId: "h1", kind: "file", messageId: "m2", fileId: "gone" }),
      );
      await waitFor(() =>
        expect(screen.container.textContent).toContain(
          "That item is no longer in this conversation.",
        ),
      );
      expect(layout.scrollTop).toBe(300);
      expect(screen.container.querySelector("[data-located]")).toBeNull();

      // Locate for real, then remove the anchor Message; returning stays put,
      // says so, and offers the way to the latest Message.
      flush(() =>
        setLocate({ request: 7, chatId: "h1", kind: "file", messageId: "m2", fileId: "f3" }),
      );
      await waitFor(() =>
        expect(
          element<HTMLElement>(screen.container, '[data-file="f3"]').getAttribute("data-located"),
        ).toBe("true"),
      );
      setMessages((held) => held.filter((known) => known.id !== "m1"));
      await new Promise((resolve) => setTimeout(resolve, 0));
      const before = layout.scrollTop;
      flush(() =>
        fireEvent.click(
          element<HTMLButtonElement>(screen.container, '[data-chat-return="previous"]'),
        ),
      );
      await waitFor(() =>
        expect(screen.container.textContent).toContain("Your earlier place is no longer here."),
      );
      expect(layout.scrollTop).toBe(before);
      expect(screen.container.querySelector('[data-chat-return="previous"]')).toBeNull();
      expect(screen.container.querySelector('[data-chat-return="latest"]')).toBeTruthy();
    } finally {
      restore();
    }
  });

  it("lands a deep link on the real row of an empty continuation Message", async () => {
    const files = fileMap(["f1", "f2", "f3", "f4"]);
    const [focusMessage, setFocusMessage] = createSignal<string | null>("m2");
    const onFocused = vi.fn(() => setFocusMessage(null));
    const screen = view({
      files,
      messages: [
        docMessage("m1", "1", ["f1", "f2"], { run: "r1" }),
        docMessage("m2", "2", ["f3", "f4"], {
          run: "r1",
          at: "2026-01-01T00:02:00.000Z",
        }),
      ],
      focusMessage,
      onFocused,
    });
    const restore = mockScrollIntoView(() => {});
    try {
      await waitFor(() => expect(onFocused).toHaveBeenCalled());
      const row = element<HTMLElement>(
        screen.container,
        '[data-file="f3"][data-source-message="m2"]',
      );
      expect(row.hidden).toBe(false);
      expect(element(screen.container, ".message-docs__head").getAttribute("aria-expanded")).toBe(
        "true",
      );
      expect(row.contains(document.activeElement)).toBe(true);
    } finally {
      restore();
    }
  });

  it("does not jump to the foot before a deep-linked Card takes focus", async () => {
    const scrolled: (string | null)[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
      scrolled.push(this.getAttribute("data-approval"));
    };
    try {
      const screen = view({ approvals: [firstUse], focus: "a1" });
      const stream = element<HTMLElement>(screen.container, ".chat__stream");
      Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
      await waitFor(() => expect(scrolled).toContain("a1"));
      expect(stream.scrollTop).toBe(0);
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
  });

  it("follows a Card appended by a status change only at the foot", async () => {
    const [approvals, setApprovals] = createSignal<Approval[]>([]);
    const [status, setStatus] = createSignal<ChatStatus>("idle");
    const screen = view({
      approvals,
      status,
      messages: [message("first", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperties(stream, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 400 },
    });
    await waitFor(() => expect(stream.scrollTop).toBe(1000));

    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    setStatus("waiting");
    setApprovals([firstUse]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(300);

    stream.scrollTop = 600;
    fireEvent.scroll(stream);
    setApprovals([{ ...firstUse, approval: "a2", action: "act2" }]);
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("releases a missing deep-link target after the authoritative read", async () => {
    const [focus, setFocus] = createSignal<string | null>("missing");
    const screen = view({
      focus,
      onFocused: () => setFocus(null),
      messages: [
        message("first", "user", "2026-01-01T00:00:00.000Z", "m1"),
        message("second", "bot", "2026-01-01T00:01:00.000Z", "m2"),
      ],
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
    await waitFor(() => expect(focus()).toBeNull());
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
  });

  it("waits for the first Run card before landing the stream", async () => {
    const [ready, setReady] = createSignal(false);
    const screen = view({
      conversationLoaded: ready,
      messages: [message("first", "user", "2026-01-01T00:00:00.000Z", "m1")],
    });
    const stream = element<HTMLElement>(screen.container, ".chat__stream");
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1000 });
    expect(element(screen.container, ".chat__loading")).toBeTruthy();
    expect(stream.classList.contains("chat__stream--loading")).toBe(true);
    expect(screen.container.querySelector(".chat-row")).toBeTruthy();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(stream.scrollTop).toBe(0);

    setReady(true);
    await waitFor(() => expect(screen.container.querySelector(".chat-row")).toBeTruthy());
    await waitFor(() => expect(stream.scrollTop).toBe(1000));
    expect(screen.container.querySelector(".chat__loading")).toBeNull();
  });

  it("shows a working Subagent in the Chat header", () => {
    const chat = {
      id: "h1",
      owner: "u1",
      bot: "b1",
      status: "idle",
      active_run: null,
      plan: null,
      waiting: null,
      background: [
        {
          subagent: "s1",
          title: "Research",
          status: "running",
          run: "r1",
        },
      ],
    } as Chat;
    const screen = view({ chat });
    expect(screen.getByText("Research · Working")).toBeTruthy();
  });

  it("shows a dismissible low-quota banner in Chat when monthly quota is below 20%", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 9_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: true,
              exhausted: false,
            },
            allow_personal_providers: true,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    const screen = view({ commands });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain("$9.00"),
    );
    const dismiss = screen.getByRole<HTMLButtonElement>("button", { name: "Dismiss" });
    expect(dismiss).toBeTruthy();
    expect(dismiss.classList.contains("icon-btn")).toBe(true);
    expect(dismiss.classList.contains("icon-btn--xs")).toBe(true);
    expect(dismiss.getAttribute("aria-label")).toBe("Dismiss");
    fireEvent.click(dismiss);
    await waitFor(() => expect(screen.container.querySelector(".chat__quota-banner")).toBeNull());
  });

  it("warns about paused Hosted Compute even when the Bot runs a Personal Model", async () => {
    // Personal Models bypass Space quota, but a billed Hosted Computer does
    // not: its pause stops the Chat whatever Model answers the Step.
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: true,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: true,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "personal" }],
      computer: { ...computer, kind: "hosted", space: true },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Hosted Compute is paused",
      ),
    );
  });

  // Hosted Compute belongs to the Computer's owner: a viewer of a shared Bot
  // pays nothing for it, so the banner must not dress the viewer's own quota up
  // as the reason the Computer stops.
  it("shows a shared Computer's owner limit without the viewer's own amount", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 9_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: true,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer has reached its owner's monthly Space spending limit; ask the Computer's owner or a Space Admin",
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.computeOwnerLimit"),
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner")?.textContent ?? "";
    expect(banner).toContain("Files in its working directory are kept");
    expect(banner).not.toContain("$9.00");
    expect(banner).not.toContain("Monthly Space quota is low");
  });

  it("does not report an unverifiable Hosted Compute quota as the owner's limit", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason: "cannot verify Hosted Compute spending quota right now; please try again",
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.computeUnavailable"),
      ),
    );
    expect(screen.container.querySelector(".chat__quota-banner")?.textContent).not.toContain(
      "owner's monthly Space spending limit",
    );
  });

  it("shows the owner their own amount on their billed Computer", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 10_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: true,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.memberExhaustedAdmin", {
          spent: "$10.00",
          limit: "$10.00",
        }),
      ),
    );
    expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain("$10.00");
    cleanup();

    const memberScreen = view({
      commands,
      account: { ...account, is_admin: false, role: "member" },
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(memberScreen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.memberExhausted", {
          spent: "$10.00",
          limit: "$10.00",
        }),
      ),
    );
  });

  it("keeps a billed Computer's Chat quiet when only managed Models are paused", async () => {
    // A Models-only pause leaves Space and Personal Models running and the
    // credit balance intact. The Computer still bills, but nothing here is
    // paused or spent, so the header shows no banner.
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 100_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 99_000_000,
              suspended: false,
              global_paused: true,
              low_credit: false,
              // A Model-only pause folds into `exhausted` on the wire.
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    for (const scope of ["space", "personal"] as const) {
      const screen = view({
        commands,
        models: [{ ...chatModel("m1", "GPT-5", true), scope }],
        computer: { ...computer, kind: "hosted" },
      });
      // Apply the resolved quota and capability answers.
      await Promise.resolve();
      flush();
      expect(screen.container.querySelector(".chat__quota-banner")).toBeNull();
      cleanup();
    }
  });

  it("still names spent credit on a billed Computer", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [chatModel("m1", "GPT-5", true)],
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Your Account Credits are used up",
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner")?.textContent ?? "";
    expect(banner).toContain(
      "The Hosted Computer stopped; files in its working directory are kept",
    );
    expect(banner).not.toContain("Space Admin");
    expect(banner).toContain("Check Credits in Console");
    expect(screen.container.querySelector(".chat__quota-banner a")).toBeNull();
  });

  it("offers the Operator support link to a Space Owner or Admin", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      allowPersonalProviders: true,
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Your Account Credits are used up",
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner");
    expect(banner?.textContent).not.toContain("Space Admin");
    expect(banner?.textContent).toContain("You can also switch to your own model.");
    const link = banner?.querySelector<HTMLAnchorElement>(".banner__action a");
    expect(link?.textContent).toBe("Request more credits");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
    expect(link?.getAttribute("target")).toBe("_blank");
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    expect(screen.getByRole("button", { name: "Dismiss" })).toBeTruthy();
  });

  it("keeps a Free Deployment Model quiet and ready at zero credits (J1/J2)", async () => {
    const freeModel: Model = {
      ...chatModel("m-free", "GPT-4o mini", true),
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 0,
              spent_micro_usd: 0,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [freeModel],
      messages: [],
    });
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("button", { name: "Dismiss" })).toBeNull();
    expect(screen.getByRole("textbox")).toBeTruthy();
  });

  it("suppresses the top quota banner on an empty Space first-run welcome (Single Voice)", async () => {
    const paidModel: Model = {
      ...chatModel("m-paid", "GPT-4o", false),
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 0,
              spent_micro_usd: 0,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [paidModel],
      providers: [{ ...modelProviders[0]!, scope: "deployment" }],
      messages: [],
    });
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("button", { name: "Dismiss" })).toBeNull();
  });

  it("offers Switch model in the quota banner when a Free Deployment Model can replace a pinned paid one (J6a)", async () => {
    const paidModel: Model = {
      ...chatModel("m-paid", "GPT-4o", false),
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const freeModel: Model = {
      ...chatModel("m-free", "GPT-4o mini", true),
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      bot: { ...bot, model: "m-paid" },
      models: [paidModel, freeModel],
      onBotModel: vi.fn(async () => true),
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "Switch model" })).toBeTruthy());
  });

  it("shows paused rather than exhausted when global_paused drops the default Deployment Model (J7)", async () => {
    const paidModel: Model = {
      ...chatModel("m-paid", "GPT-4o", false),
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: true,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [paidModel],
      providers: [{ ...modelProviders[0]!, scope: "deployment" }],
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() => expect(screen.getByText(/Deployment Models are paused/i)).toBeTruthy());
    expect(screen.queryByText(/Your Account Credits are used up/i)).toBeNull();
  });

  it("uses compute-only credit wording when a Free Deployment Model runs on an owned billed Computer (J8)", async () => {
    const freeModel: Model = {
      ...chatModel("m-free", "GPT-4o mini", true),
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 0,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 10_000_000,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [freeModel],
      computer: { ...computer, kind: "hosted" },
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() =>
      expect(screen.getByText(t("chat.quotaBanner.computeExhausted"))).toBeTruthy(),
    );
    expect(screen.queryByText(/switch to your own model/i)).toBeNull();
    cleanup();

    // A 0-credit user on a Free Deployment Model still sees another User's drained Hosted Computer banner.
    const sharedDrained = view({
      commands,
      models: [freeModel],
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer cannot run because its owner's Deployment credit is exhausted; ask the Computer's owner or run on a Local Computer",
      },
      messages: [message("hello", "user", "2026-01-01T00:00:00Z", "msg1")],
    });
    await waitFor(() =>
      expect(
        sharedDrained.getByText(t("chat.quotaBanner.computeOwnerCredit"), { exact: false }),
      ).toBeTruthy(),
    );
  });

  it("does not offer a personal Model when the Space does not allow one", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: false,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      allowPersonalProviders: false,
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Your Account Credits are used up",
      ),
    );
    expect(screen.container.querySelector(".chat__quota-banner")?.textContent).not.toContain(
      "switch to your own model",
    );
  });

  it("guides a Member to Credits in Console and shows the Operator credit link", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      account: { ...account, is_admin: false, role: "member" },
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Your Account Credits are used up",
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner");
    expect(banner?.textContent).not.toContain("Contact the Space Owner");
    expect(banner?.textContent).not.toContain("Space Admin");
    expect(banner?.querySelector<HTMLAnchorElement>(".banner__action a")?.textContent).toBe(
      "Request more credits",
    );
  });

  it("explains a quota failure in a Bot Message with the reader's role", async () => {
    const raw =
      "I could not answer: your Account Deployment credit is exhausted ($1.00 / $2.00); check Billing in Console or switch to a Space or Personal Model";
    const memberView = view({
      account: { ...account, is_admin: false, role: "member" },
      messages: [docMessage("m1", "1", [], { text: raw })],
    });
    await waitFor(() =>
      expect(memberView.container.textContent).toContain(
        t("chat.failure.quota.deployment_credit_member"),
      ),
    );
    expect(memberView.container.textContent).not.toContain("Contact the Space Owner");
    cleanup();

    const ownerView = view({
      messages: [docMessage("m1", "1", [], { text: raw })],
    });
    await waitFor(() =>
      expect(ownerView.container.textContent).toContain(
        t("chat.failure.quota.deployment_credit_admin"),
      ),
    );
    expect(ownerView.container.textContent).not.toContain("Space Admin");
  });

  it("names suspended access instead of spent credit alongside a Model pause", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 100_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 99_000_000,
              suspended: true,
              global_paused: true,
              low_credit: false,
              exhausted: true,
              billing_support_url: "https://example.com/credits",
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [chatModel("m1", "GPT-5", true)],
      computer: { ...computer, kind: "hosted" },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.creditSuspendedAdmin"),
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner");
    expect(banner?.textContent).not.toContain("credit is used up");
    const link = banner?.querySelector<HTMLAnchorElement>(".banner__action a");
    expect(link?.textContent).toBe("Contact Operator");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
  });

  it("names only managed Models when a Deployment Model is paused", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 100_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 99_000_000,
              suspended: false,
              global_paused: true,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Deployment Models are paused",
      ),
    );
    const banner = screen.container.querySelector(".chat__quota-banner")?.textContent ?? "";
    expect(banner).not.toContain("Hosted Computers");
  });

  // A shared Bot's Space Model spend still counts against the viewer's own
  // monthly limit, even though the Computer it runs on belongs to another
  // User; a Deployment Model draws from Account credit instead.
  it("evaluates the viewer's own Space limit only for Space Models on another User's billed Computer", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 10_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: true,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const spaceScreen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: { ...computer, kind: "hosted", owner: "u2" },
    });
    await waitFor(() =>
      expect(
        spaceScreen.getByText(
          t("chat.quotaBanner.memberExhaustedAdmin", {
            spent: "$10.00",
            limit: "$10.00",
          }),
          { exact: false },
        ),
      ).toBeTruthy(),
    );
    cleanup();

    const depScreen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "deployment" }],
      computer: { ...computer, kind: "hosted", owner: "u2" },
    });
    await Promise.resolve();
    flush();
    expect(depScreen.queryByRole("button", { name: "Dismiss" })).toBeNull();
    cleanup();
  });

  it("hides the viewer's own Deployment credit on another User's Hosted Computer and shows owner-safe drain wording", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 10_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 10_000_000,
              remaining_micro_usd: 0,
              suspended: true,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    // Without a drain on the owner's Computer, a Space Model on another User's
    // billed Computer must not display the viewer's own exhausted/suspended credit.
    const healthyOther = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: { ...computer, kind: "hosted", owner: "u2" },
    });
    await Promise.resolve();
    flush();
    expect(healthyOther.queryByRole("button", { name: "Dismiss" })).toBeNull();
    cleanup();

    // When the owner's Computer drains for exhausted credit, show owner-safe wording.
    const creditDrained = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer cannot run because its owner's Deployment credit is exhausted; ask the Computer's owner or run on a Local Computer",
      },
    });
    await waitFor(() =>
      expect(
        creditDrained.getByText(t("chat.quotaBanner.computeOwnerCredit"), { exact: false }),
      ).toBeTruthy(),
    );
    cleanup();

    // When the owner's free or billed Computer drains for suspension, show owner-safe wording.
    const suspendedDrained = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "space" }],
      computer: {
        ...computer,
        kind: "hosted",
        owner: "u2",
        draining_reason:
          "this Bot's Hosted Computer is suspended by the Deployment Operator; ask the Computer's owner or run on a Local Computer",
      },
    });
    await waitFor(() =>
      expect(
        suspendedDrained.getByText(t("chat.quotaBanner.computeOwnerSuspended"), { exact: false }),
      ).toBeTruthy(),
    );
    cleanup();
  });

  it("warns the owner of a free Hosted Computer when their Account is suspended", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 10_000_000,
              spent_micro_usd: 0,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 0,
              remaining_micro_usd: 10_000_000,
              suspended: true,
              global_paused: false,
              low_credit: false,
              exhausted: true,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 0,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    const screen = view({
      commands,
      models: [{ ...chatModel("m1", "GPT-5", true), scope: "personal" }],
      computer: { ...computer, kind: "hosted", owner: "u1" },
    });
    await waitFor(() =>
      expect(
        screen.getByText(t("chat.quotaBanner.creditSuspendedAdmin"), { exact: false }),
      ).toBeTruthy(),
    );
  });

  it("does not show Space monthly limit exhaustion for Deployment Models or multi-Space billed Compute", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 10_000_000,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: true,
            },
            allow_personal_providers: true,
            hosted_compute_paused: false,
            deployment_credit: {
              granted_micro_usd: 50_000_000,
              spent_micro_usd: 1_000_000,
              compute_spent_micro_usd: 0,
              model_spent_micro_usd: 1_000_000,
              remaining_micro_usd: 49_000_000,
              suspended: false,
              global_paused: false,
              low_credit: false,
              exhausted: false,
            },
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 60_000,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;

    for (const scope of ["deployment", "personal"] as const) {
      const screen = view({
        commands,
        models: [{ ...chatModel("m1", "GPT-5", true), scope }],
        computer: { ...computer, kind: "hosted", owner: "u1" },
      });
      await Promise.resolve();
      flush();
      expect(screen.queryByRole("button", { name: "Dismiss" })).toBeNull();
      cleanup();
    }
  });

  // The capability read can still hold the state from when the Computer was
  // opened; the per-round quota read is the one that sees a new pause.
  it("warns about a paused free Hosted Computer when only the quota read knows", async () => {
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: 10_000_000,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            hosted_compute_paused: true,
          };
        }
        if (name === "computer_capabilities") {
          return {
            hosted_computers: true,
            limit: 3,
            used: 1,
            space_limit: 5,
            space_used: 1,
            always_on: false,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: 0,
            compute_paused: false,
          };
        }
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      commands,
      models: [chatModel("m1", "GPT-5", true)],
      computer: { ...computer, kind: "hosted", space: true },
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        "Hosted Compute is paused",
      ),
    );
  });
});

// A Group with, or without, a shared Canvas. A list entry carries no body; it
// names presence instead.
function canvasGroup(canvas?: Group["canvas"], present?: boolean): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
    ...(canvas ? { canvas } : {}),
    ...(present === undefined ? {} : { canvas_present: present }),
  };
}

function canvasOf(
  revision: number,
  content: string,
  author: "user" | "bot" = "user",
): NonNullable<Group["canvas"]> {
  return {
    revision,
    content,
    updated_at: "2026-01-02T09:00:00.000Z",
    updated_by: { kind: author, id: author === "bot" ? "b1" : "u1" },
  };
}

describe("ChatView Group views", () => {
  it("hides the switcher on a quiet Group and marks waiting over unread on Threads", async () => {
    const quiet = view({
      conversationId: "g1",
      group: testGroup(),
      messages: [],
      commands: threadCommands(),
    });
    await waitFor(() =>
      expect(quiet.container.querySelector('[aria-label="Group view"]')).toBeNull(),
    );
    cleanup();

    const root = {
      ...message("Ship it", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const unread = view({
      conversationId: "g1",
      group: testGroup(),
      messages: [root],
      commands: threadCommands(),
      unreadThreads: {
        m1: {
          thread: "m1",
          root_preview: "Ship it",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T09:05:00.000Z",
          latest_author: { kind: "bot", id: "b1" },
          latest_preview: "Reply",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
    });
    const unreadSwitch = await waitFor(() => {
      const control = unread.container.querySelector<HTMLFieldSetElement>(
        '[aria-label="Group view"]',
      );
      if (!control) throw new Error("no Group view switch");
      return control;
    });
    expect(
      [...unreadSwitch.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual(["Chat", "Threads"]);
    expect(unread.getByRole("button", { name: "Threads — New replies" })).toBeTruthy();
    cleanup();

    const waiting = view({
      conversationId: "g1",
      group: testGroup(),
      messages: [root],
      commands: threadCommands(),
      questions: {
        q1: {
          question: "q1",
          answer: null,
          message: "m1",
          run: "r1",
          chat: "g1",
          bot: "b1",
          acting: "u1",
          step: 1,
          index: 0,
          call: "ask",
          input: { text: "Ship it?", options: ["Yes", "No"] },
          decision: null,
          expired: false,
          expires_at: null,
          closed: false,
          seq: "2",
        },
      },
      attentionEntries: [
        {
          kind: "question",
          question: {
            question: "q1",
            answer: null,
            message: "m1",
            run: "r1",
            chat: "g1",
            bot: "b1",
            acting: "u1",
            step: 1,
            index: 0,
            call: "ask",
            input: { text: "Ship it?", options: ["Yes", "No"] },
            decision: null,
            expired: false,
            expires_at: null,
            closed: false,
            seq: "2",
            direct: true,
            can_answer: true,
            waiting_on: "u1",
          },
          conversation: testGroup(),
          conversationId: "g1",
          bot: "b1",
          botName: "Scout",
          detail: "Ship it?",
          waitingOn: "u1",
        },
      ],
    });
    expect(waiting.getByRole("button", { name: "Threads — Waiting on you" })).toBeTruthy();
  });
});

// The Chat's own commands are unrelated to the Canvas; these answer the reads a
// mounted Group view always makes, and hand the Canvas save/show to the test.
function canvasCommands(
  save: (args: { group: string; expected_revision: number; content: string }) => unknown,
  show: (args: { group: string }) => Group,
): Commands {
  return {
    command: vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_canvas_save") {
        return save(args as { group: string; expected_revision: number; content: string });
      }
      if (name === "group_show") return show(args as { group: string });
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    }),
  } as unknown as Commands;
}

describe("ChatView Group Canvas", () => {
  function openCanvas(screen: ReturnType<typeof view>) {
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(screen.baseElement, "#group-view-canvas")),
    );
  }

  async function canvasBody(screen: ReturnType<typeof view>, text: string) {
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__read")?.textContent).toContain(text),
    );
  }

  function canvasButton(screen: ReturnType<typeof view>, label: string): HTMLButtonElement {
    const found = [
      ...screen.baseElement.querySelectorAll<HTMLButtonElement>(".group-canvas button"),
    ].find((known) => known.textContent === label);
    if (!found) throw new Error(`no ${label} control in the Canvas`);
    return found;
  }

  function closeButton(screen: ReturnType<typeof view>): HTMLButtonElement {
    return element<HTMLButtonElement>(screen.baseElement, ".group-canvas-dialog .dialog__close");
  }

  async function dialogGone(screen: ReturnType<typeof view>) {
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeNull(),
    );
  }

  // Let one resolved or refused command finish its await chain and its DOM
  // update before a test reads the state it left behind.
  async function settle() {
    await new Promise((resolve) => setTimeout(resolve, 0));
    flush();
  }

  it("opens Canvas as a dialog over the conversation and closes back to it", async () => {
    const listed = canvasGroup(undefined, true);
    const full = canvasGroup(canvasOf(2, "# Plan"));
    const show = vi.fn(() => full);
    const screen = view({
      group: listed,
      commands: canvasCommands(() => ({}), show),
    });
    const control = element<HTMLButtonElement>(screen.baseElement, "#group-view-canvas");
    expect(control.getAttribute("aria-haspopup")).toBe("dialog");
    expect(control.getAttribute("aria-expanded")).toBe("false");
    control.focus();
    openCanvas(screen);
    await waitFor(() => expect(screen.baseElement.querySelector(".group-canvas")).toBeTruthy());

    expect(control.getAttribute("aria-expanded")).toBe("true");
    expect(control.classList.contains("chat__canvas-entry--open")).toBe(true);
    expect(element(screen.baseElement, "section.chat").classList.contains("chat--canvas")).toBe(
      false,
    );
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    expect(screen.baseElement.querySelector("form.composer")).toBeTruthy();
    // Read mode is the initial mode: opening a phone sheet must not summon the
    // keyboard by focusing the editor.
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
    expect(document.activeElement?.classList.contains("group-canvas__textarea")).toBe(false);
    await canvasBody(screen, "Plan");
    expect(show).toHaveBeenCalledWith({ group: "g1" });
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v2");
    expect(element(screen.baseElement, ".group-canvas__updated").textContent).toContain("Mira");

    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(control.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(document.activeElement).toBe(control));
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    expect(localStorage.getItem("neha.group_view.g1")).toBeNull();
  });

  it("opens from an external Canvas request without replacing the conversation", async () => {
    const full = canvasGroup(canvasOf(2, "# Plan"));
    requestGroupView("g1", "canvas");
    const screen = view({
      group: canvasGroup(undefined, true),
      commands: canvasCommands(
        () => ({}),
        () => full,
      ),
    });
    await waitFor(() => expect(screen.baseElement.querySelector(".group-canvas")).toBeTruthy());
    await canvasBody(screen, "Plan");
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    expect(screen.baseElement.querySelector("form.composer")).toBeTruthy();
  });

  it("reads the body with group_show and keeps it when a list update has no body", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let shown = canvasGroup(canvasOf(2, "# Body from read"), true);
    const show = vi.fn(() => shown);
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return show();
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({
      group,
      commands: { command } as unknown as Commands,
    });
    openCanvas(screen);
    await canvasBody(screen, "Body from read");
    expect(show).toHaveBeenCalledTimes(1);

    // A later list refresh still carries no body. It must not blank what the
    // reader already sees, and its unchanged presence asks for no read.
    flush(() => setGroup(canvasGroup(undefined, true)));
    expect(element(screen.baseElement, ".group-canvas__read").textContent).toContain(
      "Body from read",
    );
    expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeNull();
    expect(show).toHaveBeenCalledTimes(1);

    // A list whose presence mark says the Canvas is gone asks for the body
    // again, and the cleared revision replaces the read view.
    shown = canvasGroup(canvasOf(3, ""), false);
    flush(() => setGroup(canvasGroup(undefined, false)));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    expect(show).toHaveBeenCalledTimes(2);
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("shows a reader the Canvas without an Edit control", async () => {
    const group = canvasGroup(canvasOf(2, "shared notes", "bot"));
    const screen = view({
      account: { ...account, id: "u2", display_name: "Grace" },
      users: [{ id: "u1", display_name: "Mira" } as User],
      bots: [bot],
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "shared notes");
    // The writer resolves from the Group's Bots; the reader gets no editor.
    expect(element(screen.baseElement, ".group-canvas__updated").textContent).toContain("Scout");
    expect(screen.baseElement.querySelector(".group-canvas .btn--primary")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
    flush(() => fireEvent.click(element(screen.baseElement, ".group-canvas__read")));
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
  });

  it("saves the whole text with the revision the reader saw and returns to chat", async () => {
    const before = canvasGroup(canvasOf(2, "# Plan"));
    const after = canvasOf(3, "# Updated");
    const save = vi.fn(() => after);
    const screen = view({
      group: canvasGroup(undefined, true),
      commands: canvasCommands(save, () => before),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(textarea.value).toBe("# Plan");
    flush(() => fireEvent.input(textarea, { target: { value: "# Updated" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await dialogGone(screen);
    expect(save).toHaveBeenCalledWith({
      group: "g1",
      expected_revision: 2,
      content: "# Updated",
    });
    openCanvas(screen);
    await canvasBody(screen, "Updated");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("edits an empty Canvas from revision zero", async () => {
    const empty = canvasGroup();
    const save = vi.fn(() => canvasOf(1, "first notes"));
    const screen = view({ group: empty, commands: canvasCommands(save, () => empty) });
    openCanvas(screen);
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "first notes" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() =>
      expect(save).toHaveBeenCalledWith({
        group: "g1",
        expected_revision: 0,
        content: "first notes",
      }),
    );
  });

  it("opens a cleared Canvas with its revision as the edit base", async () => {
    const cleared = canvasGroup(canvasOf(1, ""), false);
    const save = vi.fn(() => canvasOf(2, "draft"));
    const screen = view({
      group: canvasGroup(undefined, false),
      commands: canvasCommands(save, () => cleared),
    });
    openCanvas(screen);
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v1");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(textarea.value).toBe("");
    flush(() => fireEvent.input(textarea, { target: { value: "draft" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() =>
      expect(save).toHaveBeenCalledWith({
        group: "g1",
        expected_revision: 1,
        content: "draft",
      }),
    );
  });

  it("focuses the editor only when the reader chooses to edit", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    expect(document.activeElement?.classList.contains("group-canvas__textarea")).toBe(false);
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    await waitFor(() => expect(document.activeElement).toBe(textarea));
  });

  it("enters the editor by tapping the document body", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(element(screen.baseElement, ".group-canvas__read")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(textarea.value).toBe("# Plan");
    await waitFor(() => expect(document.activeElement).toBe(textarea));
  });

  it("keeps an unsaved draft across close and reopen and discards it only on request", async () => {
    const group = canvasGroup(canvasOf(2, "# Old"));
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Old");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "# Not saved" } }));

    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();

    openCanvas(screen);
    const restored = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(restored.value).toBe("# Not saved");
    expect(screen.baseElement.querySelector(".group-canvas__revision")).toBeNull();
    flush(() => fireEvent.click(canvasButton(screen, "Discard changes")));
    await canvasBody(screen, "Old");
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
  });

  it("advances to a live clear and removes the header dot", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    const full = canvasGroup(canvasOf(1, "# Notes"), true);
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => full,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Notes");
    expect(element(screen.baseElement, "#group-view-canvas .chat__group-view-dot")).toBeTruthy();

    // A live clear at revision 2: the confirmed Canvas advances at once and
    // the header stops marking it.
    flush(() => setGroup(canvasGroup(canvasOf(2, ""), false)));
    await waitFor(() =>
      expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v2"),
    );
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    expect(screen.baseElement.querySelector("#group-view-canvas .chat__group-view-dot")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__read")).toBeNull();
  });

  it("keeps the text on a conflict and reloads the newer Canvas", async () => {
    const conflict = Object.assign(new Error("stale revision"), {
      code: "conflict",
      message:
        "the Canvas is at (revision 4, updated_by user u2); expected revision 2. Reload the Canvas and retry.",
    });
    const save = vi.fn(() => {
      throw conflict;
    });
    let shown = canvasGroup(canvasOf(2, "# Old"));
    const show = vi.fn(() => shown);
    const screen = view({
      group: canvasGroup(undefined, true),
      commands: canvasCommands(save, show),
    });
    openCanvas(screen);
    await canvasBody(screen, "Old");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "# Mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeTruthy(),
    );
    // The editor and the reader's text stay; the alert names the current
    // revision from the refusal.
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeTruthy();
    expect(
      (screen.baseElement.querySelector(".group-canvas__textarea") as HTMLTextAreaElement).value,
    ).toBe("# Mine");
    expect(element(screen.baseElement, ".group-canvas__conflict").textContent).toContain(
      "Another member saved",
    );
    expect(element(screen.baseElement, ".group-canvas__conflict").textContent).toContain(
      "revision 4",
    );
    shown = canvasGroup(canvasOf(4, "# Fresh"), true);
    flush(() => fireEvent.click(canvasButton(screen, "Reload")));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull(),
    );
    await canvasBody(screen, "Fresh");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v4");
  });

  it("keeps the draft when a newer Canvas lands while the save is in flight", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let shown = canvasGroup(canvasOf(2, "# Old"), true);
    let resolveSave: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return shown;
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          resolveSave = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "Old");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "# Mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));

    // A newer save lands while this one is still in flight: revision 3 is
    // confirmed at once, while the draft and its base revision stay separate.
    shown = canvasGroup(canvasOf(3, "# Newer"), true);
    flush(() => setGroup(shown));
    await waitFor(() => expect(shown.canvas?.revision).toBe(3));

    // The older save answers afterwards. It must not pass for the current
    // Canvas; the draft stays and the panel asks the reader to reload.
    resolveSave(canvasOf(2, "# Mine"));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeTruthy(),
    );
    expect(
      (screen.baseElement.querySelector(".group-canvas__textarea") as HTMLTextAreaElement).value,
    ).toBe("# Mine");
    expect(element(screen.baseElement, ".group-canvas__conflict").textContent).toContain(
      "revision 3",
    );
    expect(command).toHaveBeenCalledWith("group_canvas_save", {
      group: "g1",
      expected_revision: 2,
      content: "# Mine",
    });

    flush(() => fireEvent.click(canvasButton(screen, "Reload")));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull(),
    );
    await canvasBody(screen, "Newer");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("keeps B's pending save when A's save settles after the reader switches", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let resolveA: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    let resolveB: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    let saveCalls = 0;
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_show") {
        const asked = args as { group: string };
        return asked.group === "g1"
          ? canvasGroup(canvasOf(2, "# A body"))
          : canvasGroup(canvasOf(5, "# B body"));
      }
      if (name === "group_canvas_save") {
        saveCalls += 1;
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          if (saveCalls === 1) resolveA = resolve;
          else resolveB = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    requestGroupView("g2", "canvas");
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "A body");
    const canvasNode = screen.baseElement.querySelector(".group-canvas");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# A mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    expect(command).toHaveBeenCalledWith("group_canvas_save", {
      group: "g1",
      expected_revision: 2,
      content: "# A mine",
    });

    flush(() => setGroup({ ...canvasGroup(canvasOf(5, "# B body")), id: "g2", name: "Other" }));
    await canvasBody(screen, "B body");
    expect(screen.baseElement.querySelector(".group-canvas")).toBe(canvasNode);

    // B starts clean: A's editor, conflict, and error belong to A.
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__error")).toBeNull();

    // B starts its own save before A answers. A's answer must not replace B's
    // body, show a conflict, or clear B's saving mark.
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const bEditor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(bEditor.value).toBe("# B body");
    flush(() => fireEvent.input(bEditor, { target: { value: "# B mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() => expect(saveCalls).toBe(2));
    expect(
      element<HTMLButtonElement>(screen.baseElement, ".group-canvas__actions .btn--primary")
        .disabled,
    ).toBe(true);

    // A's save carries a revision newer than B's. If the answer were applied
    // to the wrong Group it would replace B's body and revision.
    resolveA(canvasOf(6, "# A saved"));
    await settle();

    const stillB = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(stillB.value).toBe("# B mine");
    expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeNull();
    expect(
      element<HTMLButtonElement>(screen.baseElement, ".group-canvas__actions .btn--primary")
        .disabled,
    ).toBe(true);

    // B's own answer completes normally with B's revision and Group id, and
    // returns to the conversation.
    resolveB(canvasOf(6, "# B saved"));
    await dialogGone(screen);
    expect(command).toHaveBeenCalledWith("group_canvas_save", {
      group: "g2",
      expected_revision: 5,
      content: "# B mine",
    });
    openCanvas(screen);
    await canvasBody(screen, "B saved");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v6");
  });

  it("ignores a refused save that lands after the reader switches Groups", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let rejectSave: (reason: unknown) => void = () => undefined;
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_show") {
        const asked = args as { group: string };
        return asked.group === "g1"
          ? canvasGroup(canvasOf(2, "# A body"))
          : canvasGroup(canvasOf(5, "# B body"));
      }
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((_, reject) => {
          rejectSave = reject;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    requestGroupView("g2", "canvas");
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "A body");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# A mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));

    flush(() => setGroup({ ...canvasGroup(canvasOf(5, "# B body")), id: "g2", name: "Other" }));
    await canvasBody(screen, "B body");

    // B is already editing when A's refusal lands, so a misplaced banner
    // would be visible in B's editor.
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const bEditor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(bEditor.value).toBe("# B body");

    rejectSave(
      Object.assign(new Error("stale revision"), {
        code: "conflict",
        message:
          "the Canvas is at (revision 4, updated_by user u2); expected revision 2. Reload the Canvas and retry.",
      }),
    );
    await settle();

    // A's refusal is not shown on B, whose body still stands.
    expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__error")).toBeNull();
    expect(element(screen.baseElement, ".group-canvas__textarea")).toBe(bEditor);
    expect(
      (screen.baseElement.querySelector(".group-canvas__textarea") as HTMLTextAreaElement).value,
    ).toBe("# B body");
    flush(() => fireEvent.click(canvasButton(screen, "Cancel")));
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v5");
  });

  it("closes while a save is pending without reopening or breaking the chat", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    let resolveSave: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          resolveSave = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# Late" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);

    // The save answers after the dialog is gone; it must not reopen the card
    // or touch the Chat that remains.
    resolveSave(canvasOf(3, "# Late"));
    await settle();
    expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeNull();
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
  });

  it("ignores a group read that settles after switching groups while closed", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    const pending = new Map<string, (value: Group) => void>();
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_show") {
        const asked = (args as { group: string }).group;
        return await new Promise<Group>((resolve) => {
          pending.set(asked, resolve);
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await waitFor(() => expect(pending.has("g1")).toBe(true));
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);

    // Changing Groups while the dialog is closed must still invalidate the
    // read that belonged to the previous Group.
    flush(() => setGroup({ ...canvasGroup(undefined, true), id: "g2", name: "Other" }));
    pending.get("g1")?.(canvasGroup(canvasOf(5, "# A late")));
    await settle();

    openCanvas(screen);
    await waitFor(() => expect(pending.has("g2")).toBe(true));
    pending.get("g2")?.({ ...canvasGroup(canvasOf(1, "# B fresh")), id: "g2", name: "Other" });
    await canvasBody(screen, "B fresh");
    expect(screen.baseElement.querySelector(".group-canvas__read")?.textContent).not.toContain(
      "A late",
    );
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v1");
  });

  it("leaves a reopened dialog open when an earlier save settles", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    let resolveSave: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          resolveSave = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# Saved" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);

    // The reader reopens while the save is still in flight. The answer may
    // update the text, but it must not close the dialog they opened again.
    openCanvas(screen);
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeTruthy(),
    );
    resolveSave(canvasOf(3, "# Saved"));
    await settle();
    expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeTruthy();
    await canvasBody(screen, "Saved");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("closes with the browser Back on a phone without replacing the conversation", async () => {
    history.replaceState({ chat: "h1" }, "");
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const screen = view({
      group,
      mobile: true,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "canvas",
    );

    history.back();
    await dialogGone(screen);
    expect((history.state as { nehaOverlay?: unknown } | null)?.nehaOverlay ?? null).toBeNull();
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    history.replaceState({}, "");
  });

  it("closes Canvas without stepping a recorded Thread's history on desktop", async () => {
    history.replaceState({ chat: "h1", nehaOverlay: { kind: "thread", thread: "t1" } }, "");
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    await waitFor(() => expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy());
    const back = vi.spyOn(window.history, "back");
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(back).not.toHaveBeenCalled();
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "thread",
    );
    history.replaceState({}, "");
  });

  it("keeps the Thread beneath Canvas across Back and Forward on a phone", async () => {
    history.replaceState({ chat: "h1", nehaOverlay: { kind: "thread", thread: "t1" } }, "");
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, mobile: true, commands: { command } as unknown as Commands });
    await waitFor(() => expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy());
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "canvas",
    );

    history.back();
    await dialogGone(screen);
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: "t1" });

    history.forward();
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeTruthy(),
    );
    await canvasBody(screen, "Plan");
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "canvas",
    );

    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    history.replaceState({}, "");
  });
});

// A Page a search result or another surface asked this conversation to open.
describe("a Page another surface asked for", () => {
  // Lets the effect's microtask chains run before the test reads the view.
  async function settle() {
    for (let turn = 0; turn < 6; turn += 1) await Promise.resolve();
  }

  // The transport answers `page_show` with the Page it was asked for.
  function pageCommands() {
    const command = vi.fn(async (name: string, args: { page?: string }) =>
      name === "page_show" ? pageOf({ id: args.page ?? "", title: `Page ${args.page}` }) : {},
    );
    return { command } as unknown as Commands;
  }

  afterEach(() => {
    clearPageOpenRequest();
  });

  it("opens the Page once, leaves other conversations' requests alone, and swaps in a later Page", async () => {
    requestPageOpen("h1", "pg1");
    const screen = view({ commands: pageCommands() });
    const viewer = () => screen.container.querySelector("[data-page-viewer]");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg1"));
    await waitFor(() =>
      expect(screen.container.querySelector(".page-viewer__head h1")?.textContent).toBe("Page pg1"),
    );
    // Consumed: nothing reopens it when the reader closes the viewer.
    expect(pageOpenRequest()).toBeNull();
    flush(() =>
      fireEvent.click(
        screen.container.querySelector<HTMLButtonElement>(".page-viewer__head .icon-btn")!,
      ),
    );
    await waitFor(() => expect(viewer()).toBeNull());

    // A request for another conversation is not this Chat's to take.
    requestPageOpen("h2", "pg9");
    await settle();
    expect(viewer()).toBeNull();
    expect(pageOpenRequest()?.page).toBe("pg9");
    clearPageOpenRequest();

    // A later Page takes the open viewer's place rather than stacking.
    requestPageOpen("h1", "pg2");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
  });

  it("replaces the top docked Page overlay when Page A changes to Page B", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(min-width: 1080px)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => true,
    }));
    requestPageOpen("h1", "pg1");
    const screen = view({ commands: pageCommands() });
    const viewer = () => screen.container.querySelector("[data-page-viewer]");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg1"));

    requestPageOpen("h1", "pg2");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    await waitFor(() =>
      expect(screen.container.querySelector(".page-viewer__head h1")?.textContent).toBe("Page pg2"),
    );
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
    expect(screen.container.querySelector(".chat__conversation")).toBeTruthy();

    // A docked Page exposes a resizable separator beside the conversation and
    // closes from its right-hand Close button.
    const resizer = screen.getByRole("separator", { name: "Page width" });
    expect(resizer.getAttribute("aria-controls")).toBe("page-viewer-pane");
    flush(() => fireEvent.keyDown(resizer, { key: "ArrowLeft", shiftKey: true }));
    expect(resizer.getAttribute("aria-valuenow")).not.toBe("0");

    // The replacement kept one Page layer: Close returns directly to the Chat
    // rather than revealing the Page A that was replaced.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await waitFor(() => expect(viewer()).toBeNull());
    requestPageOpen("h1", "pg3");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg3"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
  });

  it("replaces the compact Page overlay and history entry when Page A changes to Page B", async () => {
    history.replaceState({ chat: "h1" }, "");
    requestPageOpen("h1", "pg1");
    const screen = view({ commands: pageCommands(), mobile: true });
    const viewer = () => screen.container.querySelector("[data-page-viewer]");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg1"));
    expect((history.state as { nehaOverlay?: { page?: string } } | null)?.nehaOverlay?.page).toBe(
      "pg1",
    );

    requestPageOpen("h1", "pg2");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
    expect((history.state as { nehaOverlay?: { page?: string } } | null)?.nehaOverlay?.page).toBe(
      "pg2",
    );

    // Back closes B to the Chat; Forward returns to the replaced entry B,
    // never to the Page A that B replaced.
    history.back();
    await waitFor(() => expect(viewer()).toBeNull());
    history.forward();
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
    await waitFor(() =>
      expect(screen.container.querySelector(".page-viewer__head h1")?.textContent).toBe("Page pg2"),
    );
    history.replaceState({}, "");
  });

  it("drops a request that waited too long for its conversation", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    try {
      vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
      requestPageOpen("h1", "pg1");
      vi.setSystemTime(new Date("2026-01-01T00:00:11Z"));
      const screen = view({ commands: pageCommands() });
      await settle();
      expect(screen.container.querySelector(".page-viewer")).toBeNull();
      expect(pageOpenRequest()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("closes a sheet over the Chat first, and opens over an open Thread", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const command = vi.fn(async (name: string, args: { page?: string; group?: string }) => {
      if (name === "page_show") return pageOf({ id: args.page ?? "" });
      if (name === "group_threads_list" || name === "task_list") return [];
      return {};
    });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() => expect(screen.container.querySelector(".chat__reply")).toBeTruthy());
    // The Members sheet covers the Chat: the request closes it, the way its own
    // Back would, and then opens the Page.
    flush(() => fireEvent.click(screen.container.querySelector(".chat__name--group")!));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    requestPageOpen("g1", "pg1");
    await waitFor(() =>
      expect(screen.container.querySelector("[data-page-viewer='pg1']")).toBeTruthy(),
    );
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());

    // With a Thread open, the Page opens above it and the Thread stays beneath.
    flush(() =>
      fireEvent.click(
        screen.container.querySelector<HTMLButtonElement>(".page-viewer__head .icon-btn")!,
      ),
    );
    await waitFor(() => expect(screen.container.querySelector(".page-viewer")).toBeNull());
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".chat__reply")));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
    requestPageOpen("g1", "pg2");
    await waitFor(() =>
      expect(screen.container.querySelector("[data-page-viewer='pg2']")).toBeTruthy(),
    );
    expect(screen.container.querySelector(".thread-view")).toBeTruthy();
  });

  it("switches an open Chat to Choose model when the live policy turns Personal Models off", async () => {
    const personalModel: Model = {
      ...chatModel("personal", "Personal model"),
      scope: "personal",
    };
    const [allow, setAllow] = createSignal<boolean | undefined>(true);
    const onSend = vi.fn(async () => "sent" as const);
    const screen = view({
      bot: { ...bot, model: "personal" },
      models: [...modelChoices, personalModel],
      providers: modelProviders,
      onBotModel: vi.fn(async () => true),
      onSend,
      allowPersonalProviders: allow,
    });
    const input = () => screen.container.querySelector<HTMLTextAreaElement>(".composer__input");

    await waitFor(() => expect(input()?.disabled).toBe(false));
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();

    flush(() => setAllow(false));
    const trigger = await waitFor(() => screen.getByRole("button", { name: "Choose model" }));
    expect(trigger.classList.contains("bot-model__trigger--choose")).toBe(true);
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(screen.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(screen.container.textContent).not.toContain(
      "Personal models are turned off in this Space. Switch to a Space model to continue.",
    );
    // The draft stays editable and sending only opens the chooser.
    const field = input();
    if (!field) throw new Error("no composer input");
    expect(field.disabled).toBe(false);
    flush(() => fireEvent.input(field, { target: { value: "draft stays" } }));
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    expect(onSend).not.toHaveBeenCalled();
    expect(field.value).toBe("draft stays");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeNull());

    // The policy returns: the same Bot is ready again without any write.
    flush(() => setAllow(true));
    await waitFor(() =>
      expect(screen.container.querySelector(".bot-model__trigger--choose")).toBeNull(),
    );
    await waitFor(() => expect(input()?.disabled).toBe(false));
  });

  it("opens the Model chooser from Choose model without offering Personal Models", async () => {
    const personalModel: Model = {
      ...chatModel("personal", "Personal model"),
      scope: "personal",
    };
    const onBotModel = vi.fn(async () => true);
    const screen = view({
      bot: { ...bot, model: "personal" },
      models: [...modelChoices, personalModel],
      providers: modelProviders,
      onBotModel,
      allowPersonalProviders: false,
    });

    const trigger = await waitFor(() => screen.getByRole("button", { name: "Choose model" }));
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    flush(() => fireEvent.click(trigger));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("the Model chooser did not open");
    expect(picker.textContent).not.toContain("Personal model");
    expect(picker.textContent).toContain("GPT-4o");

    const row = [
      ...picker.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
    ].find((entry) => entry.textContent?.includes("GPT-4o"));
    if (!row) throw new Error("no GPT-4o row");
    flush(() =>
      fireEvent.click(
        row.querySelector<HTMLInputElement>('input[type="radio"]') as HTMLInputElement,
      ),
    );
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m2", null));
  });
});

describe("ChatView queued Hosted Computer hint", () => {
  it("opens the Bot's Computer settings from the hint without stopping the queued Run", () => {
    vi.useFakeTimers();
    try {
      const onStop = vi.fn();
      const onOpenBotComputerSettings = vi.fn();
      const onOpenComputers = vi.fn();
      const queued: Computer = {
        ...computer,
        id: "p5",
        name: "Default Computer",
        kind: "hosted",
        space: false,
        screen: true,
        online: false,
        asleep: false,
        starting: true,
        queued: true,
      };
      const local: Computer = { ...computer, id: "p1", name: "Studio Laptop", online: true };
      const activity: RunActivity = {
        run: "r1",
        bot: "b1",
        step: 1,
        actions: [
          {
            action: "a1",
            step: 1,
            tool: "shell",
            server: null,
            computer: "p5",
            status: "running",
            error: null,
            image: null,
            summary: "检查部署配置",
          } as RunActivity["actions"][number],
        ],
        plan: [],
        files: [],
        error: null,
        usage: null,
      };
      const screen = view({
        busy: true,
        status: "working",
        canStop: true,
        onStop,
        computer: queued,
        bot: { ...bot, computer: "p5" },
        computers: [queued, local],
        onOpenBotComputerSettings,
        onOpenComputers,
        activity,
      });
      vi.advanceTimersByTime(5000);
      flush();
      const hint = screen.container.querySelector<HTMLElement>(".activity__queue-hint");
      expect(hint?.dataset.queueHint).toBe("useLocal");
      const link = screen.container.querySelector<HTMLButtonElement>(".queue-hint__link");
      expect(link).not.toBeNull();
      flush(() => fireEvent.click(link as HTMLButtonElement));
      expect(onOpenBotComputerSettings).toHaveBeenCalledTimes(1);
      expect(onOpenBotComputerSettings).toHaveBeenCalledWith("b1");
      expect(onStop).not.toHaveBeenCalled();
      expect(onOpenComputers).not.toHaveBeenCalled();
      expect(screen.container.querySelector(".activity--working")).not.toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("opens the Run's Bot Computer settings from a Group queued hint", () => {
    vi.useFakeTimers();
    try {
      const onOpenBotComputerSettings = vi.fn();
      const onOpenComputers = vi.fn();
      const queued: Computer = {
        ...computer,
        id: "p5",
        name: "Default Computer",
        kind: "hosted",
        space: false,
        screen: true,
        online: false,
        asleep: false,
        starting: true,
        queued: true,
      };
      const local: Computer = { ...computer, id: "p1", name: "Studio Laptop", online: true };
      const activity: RunActivity = {
        run: "r1",
        bot: "b1",
        step: 1,
        actions: [
          {
            action: "a1",
            step: 1,
            tool: "shell",
            server: null,
            computer: "p5",
            status: "running",
            error: null,
            image: null,
            summary: "检查部署配置",
          } as RunActivity["actions"][number],
        ],
        plan: [],
        files: [],
        error: null,
        usage: null,
      };
      const screen = view({
        group: testGroup(),
        bots: [bot],
        status: "working",
        busy: true,
        computer: queued,
        bot: { ...bot, computer: "p5" },
        computers: [queued, local],
        activities: [activity],
        onOpenBotComputerSettings,
        onOpenComputers,
      });
      vi.advanceTimersByTime(5000);
      flush();
      const hint = screen.container.querySelector<HTMLElement>(".activity__queue-hint");
      expect(hint?.dataset.queueHint).toBe("useLocal");
      const link = screen.container.querySelector<HTMLButtonElement>(".queue-hint__link");
      expect(link).not.toBeNull();
      flush(() => fireEvent.click(link as HTMLButtonElement));
      expect(onOpenBotComputerSettings).toHaveBeenCalledTimes(1);
      expect(onOpenBotComputerSettings).toHaveBeenCalledWith("b1");
      expect(onOpenComputers).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("ChatView computer list for a queued Hosted Computer", () => {
  const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";
  const queuedComputer: Computer = {
    ...computer,
    id: "p5",
    name: "Default Computer",
    kind: "hosted",
    space: false,
    screen: true,
    online: false,
    asleep: false,
    starting: true,
    queued: true,
  };
  const queuedActivity: RunActivity = {
    run: "r1",
    bot: "b1",
    step: 1,
    actions: [
      {
        action: "a1",
        step: 1,
        tool: "shell",
        server: null,
        computer: "p5",
        status: "running",
        error: null,
        image: null,
        summary: "检查部署配置",
      } as RunActivity["actions"][number],
    ],
    plan: [],
    files: [],
    error: null,
    usage: null,
  };

  it("reads the Computer list once when a queued Hosted Computer opens with no list", () => {
    const onRefreshComputers = vi.fn(async () => {});
    view({
      computers: [],
      computer: queuedComputer,
      bot: { ...bot, computer: "p5" },
      status: "working",
      busy: true,
      activity: queuedActivity,
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
    // A later render with the same state asks for nothing more.
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
  });

  it("reads the Computer list once when the failed Run says the queue was full", () => {
    const onRefreshComputers = vi.fn(async () => {});
    view({
      computers: [],
      computer: null,
      status: "failed",
      activity: {
        run: "r1",
        bot: "b1",
        step: 0,
        actions: [],
        plan: [],
        files: [],
        error: QUEUE_BUSY,
        failed: true,
        usage: null,
      },
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
  });

  it("does not read the Computer list when it is already loaded or the failure is not the queue", () => {
    const onRefreshComputers = vi.fn(async () => {});
    view({
      computers: [queuedComputer, computer],
      computer: queuedComputer,
      bot: { ...bot, computer: "p5" },
      status: "working",
      busy: true,
      activity: queuedActivity,
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).not.toHaveBeenCalled();

    view({
      computers: [],
      computer: null,
      status: "failed",
      activity: {
        run: "r2",
        bot: "b1",
        step: 0,
        actions: [],
        plan: [],
        files: [],
        error: "the shell exited with code 1",
        failed: true,
        usage: null,
      },
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).not.toHaveBeenCalled();
  });
});

describe("ChatView coding conversations", () => {
  const AT = "2026-01-01T09:00:00.000Z";
  const ENDED_AT = "2026-01-01T09:09:00.000Z";

  function codingItem(overrides: Partial<BackgroundProcessItem> = {}): BackgroundProcessItem {
    return {
      session_id: "s1",
      computer: "p1",
      bot: "b1",
      status: "running",
      started_at: AT,
      can_inspect: true,
      can_stop: true,
      chat: "h1",
      label: "Fix the layout",
      command: "dsh --profile headless",
      cwd: "/work",
      pty: true,
      watch_armed: false,
      agent_tool: "dsh",
      agent_session_id: "as1",
      origin_message: "m1",
      ...overrides,
    };
  }

  function codingSnapshot(
    overrides: Partial<CommandResultMap["background_process_inspect"]> = {},
  ): CommandResultMap["background_process_inspect"] {
    return {
      session_id: "s1",
      computer: "p1",
      bot: "b1",
      status: "exited",
      pty: true,
      can_stop: false,
      label: "Fix the layout",
      cwd: "/work",
      started_at: AT,
      exit_code: 0,
      conversation: {
        tool: "dsh",
        agent_session_id: "as1",
        status: "completed",
        turns: [
          {
            process_session_id: "s1",
            started_at: AT,
            ended_at: ENDED_AT,
            status: "completed",
            prompt: "Please fix the layout.",
            replies: ["Fixed."],
          },
        ],
      },
      ...overrides,
    };
  }

  function codingCommands(
    sessions: () => BackgroundProcessItem[],
    inspect: () => CommandResultMap["background_process_inspect"] = () => codingSnapshot(),
  ): Commands {
    return {
      command: vi.fn(async (name: string) => {
        if (name === "background_process_list") return { sessions: sessions() };
        if (name === "background_process_inspect") return inspect();
        if (name === "group_threads_list" || name === "task_list") return [];
        if (name === "conversation_read") return { messages: [], has_more: false };
        return {};
      }),
    } as unknown as Commands;
  }

  function wake(commands: Commands, computer = "p1") {
    (
      commands as unknown as { onBackgroundProcessesChanged?: (changed: string) => void }
    ).onBackgroundProcessesChanged?.(computer);
  }

  it("offers one running conversation under the title and returns to its Message", async () => {
    const userMessage = message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1");
    const commands = codingCommands(() => [codingItem()]);
    const screen = view({
      messages: [userMessage],
      commands,
      chat: { id: "h1", bot: "b1" } as Chat,
      computers: [computer],
    });
    const summary = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, ".coding-summary"),
    );
    expect(summary.textContent).toContain("Coding chat");
    expect(summary.textContent).toContain("Fix the layout");
    expect(summary.textContent).toContain("Running");
    expect(
      (commands.command as unknown as ReturnType<typeof vi.fn>).mock.calls.filter(
        ([name]) => name === "background_process_list",
      ),
    ).toHaveLength(1);
    const entry = element<HTMLButtonElement>(
      screen.container,
      'article[data-message="m1"] .coding-entry--message',
    );
    expect(entry.getAttribute("aria-label")).toBe("View coding chat for Fix the layout");

    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(commands.command).toHaveBeenCalledWith("background_process_inspect", {
      computer: "p1",
      session_id: "s1",
      view: "conversation",
    });
    expect(element<HTMLElement>(document.body, ".coding-conv__title").textContent).toBe(
      "Fix the layout",
    );
    expect(element<HTMLElement>(document.body, ".coding-conv__subtitle").textContent).toBe(
      "Scout with dsh · Read-only",
    );
    expect(element<HTMLElement>(document.body, ".coding-conv__ended").textContent).toBe(
      "Ended · 9 min",
    );
    expect(document.body.querySelector('.coding-conv [role="alert"]')).toBeNull();
    expect(document.body.querySelector(".coding-conv__switch")).toBeNull();

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more")));
    const info = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv__info"));
    expect(info.textContent).toContain("Conversation info");
    expect(info.textContent).toContain("Studio Laptop");
    expect(info.textContent).toContain("Scout");
    expect(info.querySelector(".coding-conv__info-copy")?.textContent).toContain("as1");
    expect(info.querySelector(".coding-conv__info-stop")).toBeNull();
    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more")));

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__return")));
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    await waitFor(() => expect(document.activeElement?.getAttribute("data-message")).toBe("m1"));
    expect(screen.container.querySelector(".chat__coding-note")?.textContent).toBe(
      "Back at the original message",
    );
  });

  it("scopes a Group root Message's picker to its topic and keeps that scope while switching", async () => {
    const secondBot: Bot = { ...bot, id: "b2", name: "Neha Dev" };
    const root = message("Plan the release", "user", "2026-01-01T08:58:00.000Z", "m1");
    const otherRoot = message("Review the copy", "user", "2026-01-01T08:58:30.000Z", "m2");
    const sessions = () => [
      codingItem({
        chat: "g1",
        thread: "m1",
        session_id: "s1",
        bot: "b1",
        agent_session_id: "a1",
        label: "First work",
        origin_message: "m1",
      }),
      codingItem({
        chat: "g1",
        thread: "m1",
        session_id: "s2",
        bot: "b2",
        agent_tool: "codex",
        agent_session_id: "a2",
        label: "Second work",
        origin_message: "m1",
      }),
      codingItem({
        chat: "g1",
        thread: "m2",
        session_id: "s3",
        bot: "b1",
        agent_session_id: "a3",
        label: "Other work",
        origin_message: "m2",
      }),
    ];
    const commands = codingCommands(sessions);
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot, secondBot],
      messages: [root, otherRoot],
      commands,
    });
    const summary = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, ".coding-summary"),
    );
    expect(summary.textContent).toContain("3 running");
    expect(screen.container.querySelectorAll(".coding-entry--message")).toHaveLength(0);
    const rootRow = await waitFor(() => screen.getByRole("button", { name: /Plan the release/ }));
    expect(rootRow.textContent).toContain("×2");
    expect(rootRow.querySelector('use[href="/sprite.svg#i-coding"]')).toBeTruthy();
    flush(() => fireEvent.click(summary));

    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    expect(element<HTMLElement>(directory, ".dialog__title").textContent).toBe("Coding chats");
    const rows = [...directory.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(rows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First work",
      "Second work",
      "Other work",
    ]);

    fireEvent.click(rows[0]!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("First work"),
    );
    const switchButton = element<HTMLButtonElement>(document.body, ".coding-conv__switch");
    fireEvent.click(switchButton);
    const picker = await waitFor(() => {
      const all = [...document.querySelectorAll<HTMLElement>(".coding-dir")];
      if (all.length < 2) throw new Error("the switch picker did not open");
      return all[all.length - 1]!;
    });
    const current = picker.querySelector<HTMLButtonElement>(
      '.coding-dir__row[aria-current="true"]',
    );
    expect(current?.querySelector(".coding-dir__title")?.textContent).toBe("First work");
    const pickerRows = [...picker.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(pickerRows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First work",
      "Second work",
      "Other work",
    ]);
    fireEvent.click(pickerRows[1]!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("Second work"),
    );
    await waitFor(() => expect(document.querySelectorAll(".coding-dir")).toHaveLength(1));

    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__back"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelectorAll(".coding-dir")).toHaveLength(1);
    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-dir .dialog__close"));
    await waitFor(() => expect(document.querySelector(".coding-dir")).toBeNull());
  });

  it("confirms a named stop, then keeps the reader open when the session ends", async () => {
    let sessions = [codingItem()];
    let snapshot: CommandResultMap["background_process_inspect"] = codingSnapshot({
      status: "running",
      can_stop: true,
      exit_code: undefined,
      conversation: {
        tool: "dsh",
        agent_session_id: "as1",
        status: "running",
        turns: [
          {
            process_session_id: "s1",
            started_at: AT,
            status: "running",
            prompt: "Please fix the layout.",
            replies: ["Working."],
            live_status: "reading",
          },
        ],
      },
    });
    const commands = codingCommands(
      () => sessions,
      () => snapshot,
    );
    const screen = view({
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
      chat: { id: "h1", bot: "b1" } as Chat,
    });
    const summary = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, ".coding-summary"),
    );
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more")));
    const info = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv__info"));
    const stopItem = await waitFor(() =>
      element<HTMLButtonElement>(info, ".coding-conv__info-stop"),
    );
    flush(() => fireEvent.click(stopItem));
    const confirm = await waitFor(() =>
      element<HTMLElement>(document.body, ".coding-conv__stop-confirm"),
    );
    expect(confirm.textContent).toContain('Stop "Fix the layout"?');
    await waitFor(() => expect(document.activeElement?.textContent).toBe("Cancel"));
    expect(commands.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
    flush(() => fireEvent.click(element<HTMLButtonElement>(confirm, ".btn")));
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );

    sessions = [
      codingItem({
        status: "exited",
        can_stop: false,
        ended_at: ENDED_AT,
      }),
    ];
    snapshot = codingSnapshot();
    wake(commands);
    await waitFor(() => expect(screen.container.querySelector(".coding-summary")).toBeNull());
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__ended")?.textContent).toContain("Ended"),
    );
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    expect(document.body.querySelector('.coding-conv [role="alert"]')).toBeNull();
  });

  it("keeps a Message-scoped picker to the conversations that share its origin", async () => {
    const userMessage = message("Do two checks", "user", "2026-01-01T08:59:00.000Z", "m1");
    const otherMessage = message("And another", "user", "2026-01-01T08:59:30.000Z", "m2");
    const sessions = [
      codingItem({
        session_id: "s1",
        label: "First check",
        agent_session_id: "a1",
        origin_message: "m1",
      }),
      codingItem({
        session_id: "s2",
        label: "Second check",
        agent_session_id: "a2",
        origin_message: "m1",
      }),
      codingItem({
        session_id: "s3",
        label: "Elsewhere",
        agent_session_id: "a3",
        origin_message: "m2",
      }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      messages: [userMessage, otherMessage],
      commands,
      chat: { id: "h1", bot: "b1" } as Chat,
    });
    const entry = await waitFor(() =>
      element<HTMLButtonElement>(
        screen.container,
        'article[data-message="m1"] .coding-entry--message',
      ),
    );
    flush(() => fireEvent.click(entry));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    const rows = [...directory.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(rows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First check",
      "Second check",
    ]);
    fireEvent.click(rows.find((row) => row.textContent?.includes("First check"))!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("First check"),
    );
    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__switch"));
    const picker = await waitFor(() => {
      const all = [...document.querySelectorAll<HTMLElement>(".coding-dir")];
      if (all.length < 2) throw new Error("the switch picker did not open");
      return all[all.length - 1]!;
    });
    const pickerRows = [...picker.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(pickerRows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First check",
      "Second check",
    ]);
    fireEvent.click(pickerRows[1]!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("Second check"),
    );
  });

  it("closes the open reader and directory when the list read is refused", async () => {
    let refuse = false;
    const sessions = [
      codingItem({ session_id: "s1", label: "First work", agent_session_id: "a1" }),
      codingItem({ session_id: "s2", label: "Second work", agent_session_id: "a2" }),
    ];
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "background_process_list") {
          if (refuse) throw new ProtocolError("forbidden", "grant revoked");
          return { sessions };
        }
        if (name === "background_process_inspect") return codingSnapshot();
        if (name === "group_threads_list" || name === "task_list") return [];
        if (name === "conversation_read") return { messages: [], has_more: false };
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
    });
    const summary = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, ".coding-summary"),
    );
    flush(() => fireEvent.click(summary));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    fireEvent.click(element<HTMLButtonElement>(directory, ".coding-dir__row"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());

    refuse = true;
    wake(commands);
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    expect(document.body.querySelector(".coding-dir")).toBeNull();
    expect(screen.container.querySelector(".coding-summary")).toBeNull();
    expect(document.body.querySelector(".coding-conv__prompt")).toBeNull();
    // The refusal is a reading state on the chat, not a stale reader kept open.
    expect(document.body.querySelector(".coding-conv__quiet")).toBeNull();
  });

  it("steps Back over a switched conversation in one press on a phone", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(max-width: 560px)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => true,
    }));
    history.replaceState({ chat: "h1" }, "");
    const sessions = [
      codingItem({ session_id: "s1", label: "First work", agent_session_id: "a1" }),
      codingItem({ session_id: "s2", label: "Second work", agent_session_id: "a2" }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      mobile: true,
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
    });
    const more = await waitFor(() => element<HTMLButtonElement>(screen.container, ".chat__more"));
    flush(() => fireEvent.click(more));
    const item = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    flush(() => fireEvent.click(item));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingDirectory: true }));
    const row = element<HTMLButtonElement>(directory, ".coding-dir__row");
    fireEvent.click(row);
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));

    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__switch"));
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingSwitch: true }));
    const picker = await waitFor(() => {
      const all = [...document.querySelectorAll<HTMLElement>(".coding-dir")];
      if (all.length < 2) throw new Error("the switch picker did not open");
      return all[all.length - 1]!;
    });
    expect(element<HTMLElement>(picker, ".dialog__title").textContent).toBe("Switch conversation");
    const rows = [...picker.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    fireEvent.click(rows.find((row) => row.textContent?.includes("Second work"))!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("Second work"),
    );
    // The picker stepped back over its own entry before the swap, so the
    // reader is the top of the stack again and one Back reaches it.
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));
    await waitFor(() => expect(document.querySelectorAll(".coding-dir")).toHaveLength(1));

    history.back();
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    expect(document.body.querySelector(".coding-dir")).not.toBeNull();
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingDirectory: true }));
    history.back();
    await waitFor(() => expect(document.body.querySelector(".coding-dir")).toBeNull());
    history.replaceState({}, "");
  });

  it("leaves no dead Back step after returning to the source message on a phone", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(max-width: 560px)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => true,
    }));
    history.replaceState({ chat: "h1" }, "");
    history.pushState({ surface: "chat" }, "");
    const sessions = [
      codingItem({ session_id: "s1", label: "First work", agent_session_id: "a1" }),
      codingItem({ session_id: "s2", label: "Second work", agent_session_id: "a2" }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      mobile: true,
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
    });
    const more = await waitFor(() => element<HTMLButtonElement>(screen.container, ".chat__more"));
    flush(() => fireEvent.click(more));
    const item = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    flush(() => fireEvent.click(item));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingDirectory: true }));
    fireEvent.click(element<HTMLButtonElement>(directory, ".coding-dir__row"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__return")));
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    await waitFor(() => expect(document.body.querySelector(".coding-dir")).toBeNull());
    // The reader and the directory under it both stepped back over their own
    // entries, so the Chat's entry is current again.
    await waitFor(() => expect(history.state).toEqual({ surface: "chat" }));
    // One more Back reaches the Chat below, never a dead step the closed
    // reader or directory used to own.
    const landed = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.back();
    await landed;
    expect(history.state).toEqual({ chat: "h1" });
    expect(document.body.querySelector(".coding-dir")).toBeNull();
    expect(document.body.querySelector(".coding-conv")).toBeNull();
    history.replaceState({}, "");
  });

  it("reaches ended coding history from the phone More menu with nothing running", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(max-width: 560px)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => true,
    }));
    const sessions = [codingItem({ status: "exited", can_stop: false, ended_at: ENDED_AT })];
    const commands = codingCommands(() => sessions);
    const screen = view({
      mobile: true,
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [],
      commands,
    });
    const more = await waitFor(() => element<HTMLButtonElement>(screen.container, ".chat__more"));
    flush(() => fireEvent.click(more));
    const item = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    flush(() => fireEvent.click(item));
    const dialog = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    expect(element<HTMLElement>(dialog, ".dialog__title").textContent).toBe("Recent coding chats");
    const row = element<HTMLButtonElement>(dialog, ".coding-dir__row");
    expect(row.textContent).toContain("Fix the layout");
    expect(row.textContent).toContain("Ended");
    fireEvent.click(row);
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
  });

  it("closes both reader and underlying directory on Close while Back returns to the directory, and keeps live Group root coding counts beside an open Thread", async () => {
    const group: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const root1 = message("Topic one", "user", "2026-01-01T08:50:00.000Z", "m1");
    const root2 = message("Topic two", "user", "2026-01-01T08:51:00.000Z", "m2");
    const sessions = [
      codingItem({
        session_id: "s1",
        chat: "g1",
        thread: "m1",
        origin_message: "m1",
        label: "Work one",
        agent_session_id: "a1",
      }),
      codingItem({
        session_id: "s2",
        chat: "g1",
        thread: "m2",
        origin_message: "m2",
        label: "Work two",
        agent_session_id: "a2",
      }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      conversationId: "g1",
      messages: [root1, root2],
      commands,
    });
    // Both roots show a live coding count inline even with 0 replies, and no
    // static coding button.
    const firstRoot = await waitFor(() => screen.getByRole("button", { name: /Topic one/ }));
    expect(firstRoot.textContent).toContain("×1");
    expect(screen.getByRole("button", { name: /Topic two/ }).textContent).toContain("×1");
    expect(screen.container.querySelectorAll(".coding-entry--message")).toHaveLength(0);

    // Open directory from summary bar -> select row -> Back (←) returns to the directory,
    // then select again -> Close (×) closes BOTH reader and directory.
    fireEvent.click(screen.getByRole("button", { name: /2 running/ }));
    const dir = await waitFor(() => {
      const found = document.body.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("expected directory dialog");
      return found;
    });
    const firstRow = dir.querySelector<HTMLButtonElement>("[data-coding-key]");
    if (!firstRow) throw new Error("expected directory row");
    fireEvent.click(firstRow);
    await waitFor(() => expect(document.body.textContent).toContain("Please fix the layout."));
    const backBtn = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.getAttribute("aria-label") === "Back",
    );
    if (!backBtn) throw new Error("expected reader Back button");
    fireEvent.click(backBtn);
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(1));

    const rowAgain = document.body.querySelector<HTMLButtonElement>("[data-coding-key]");
    if (!rowAgain) throw new Error("expected directory row after Back");
    fireEvent.click(rowAgain);
    await waitFor(() => expect(document.body.textContent).toContain("Please fix the layout."));
    const dialogs = [...document.body.querySelectorAll<HTMLElement>('[role="dialog"]')];
    const readerDialog = dialogs[dialogs.length - 1];
    const readerClose = readerDialog?.querySelector<HTMLButtonElement>(
      'button[aria-label="Close"]',
    );
    if (!readerClose) throw new Error("expected reader close button");
    fireEvent.click(readerClose);
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(0));

    // Open desktop side-by-side Thread for m1: Group root m2 keeps its live
    // coding count and still has no static coding button.
    const replyBtn = screen.container.querySelector<HTMLButtonElement>(
      'article[data-message="m1"] button[aria-label*="Reply"]',
    );
    if (!replyBtn) throw new Error("expected Reply button on Group root m1");
    fireEvent.click(replyBtn);
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Reply in this Thread" })).toBeTruthy(),
    );
    expect(screen.getByRole("button", { name: /Topic two/ }).textContent).toContain("×1");
    expect(screen.container.querySelectorAll(".coding-entry--message")).toHaveLength(0);
  });

  it("returns from Board view back to the Group stream and locates the origin message, and keeps Switch current on late session id", async () => {
    const group: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const root1 = message("Ship checkout", "user", "2026-01-01T08:50:00.000Z", "m1");
    let sessions: BackgroundProcessItem[] = [
      codingItem({
        session_id: "s1",
        chat: "g1",
        thread: "m1",
        origin_message: "m1",
        label: "Checkout fix",
        agent_session_id: undefined,
      }),
      codingItem({
        session_id: "s2",
        chat: "g1",
        thread: "m1",
        origin_message: "m1",
        label: "Docs pass",
        agent_session_id: "as-2",
        started_at: "2026-01-01T09:01:00.000Z",
      }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      conversationId: "g1",
      messages: [root1],
      commands,
    });
    const summaryBtn = await waitFor(() => {
      const summary = screen.container.querySelector<HTMLButtonElement>(".coding-summary");
      if (!summary) throw new Error("expected the running coding summary");
      return summary;
    });

    // Switch Group to Board view via More menu.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "More actions for Launch" })));
    const boardAction = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-group-action="board"]'),
    );
    flush(() => fireEvent.click(boardAction));
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeTruthy());

    // Open directory from summary bar while in Board view -> open Checkout fix.
    fireEvent.click(summaryBtn);
    const dir = await waitFor(() => {
      const found = document.body.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("expected directory dialog");
      return found;
    });
    const rows = [...dir.querySelectorAll<HTMLButtonElement>("[data-coding-key]")];
    const checkoutRow = rows.find((r) => r.textContent?.includes("Checkout fix"));
    if (!checkoutRow) throw new Error("expected Checkout fix row");
    fireEvent.click(checkoutRow);
    await waitFor(() => expect(document.body.textContent).toContain("Please fix the layout."));

    // Late agent_session_id arrives for s1, re-rooting its entry key; Switch picker
    // must still mark Checkout fix as aria-current="true".
    const [firstSession, secondSession] = sessions;
    if (!firstSession || !secondSession) throw new Error("expected two sessions");
    sessions = [{ ...firstSession, agent_session_id: "late-as-1" }, secondSession];
    wake(commands);
    const switchBtn = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find((b) =>
      b.textContent?.includes("Switch conversation"),
    );
    if (!switchBtn) throw new Error("expected Switch conversation button");
    fireEvent.click(switchBtn);
    const picker = await waitFor(() => {
      const all = [...document.body.querySelectorAll<HTMLElement>('[role="dialog"]')];
      if (all.length < 3) throw new Error("no switch picker");
      return all[all.length - 1]!;
    });
    const current = picker.querySelector<HTMLButtonElement>(
      '[data-coding-key][aria-current="true"]',
    );
    expect(current?.textContent).toContain("Checkout fix");
    const pickerClose = picker.querySelector<HTMLButtonElement>('button[aria-label="Close"]');
    if (!pickerClose) throw new Error("expected picker close button");
    fireEvent.click(pickerClose);
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(2));

    // Clicking Back to message switches Group out of Board view back into stream
    // and focuses m1.
    const returnBtn = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find((b) =>
      b.textContent?.includes("Back to message"),
    );
    if (!returnBtn) throw new Error("expected Back to message button");
    flush(() => fireEvent.click(returnBtn));
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(0));
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeNull());
    await waitFor(() => expect(screen.getByText("Back at the original message")).toBeTruthy());
    expect(document.activeElement).toBe(
      screen.container.querySelector('article[data-message="m1"]'),
    );
  });

  it("omits source_chat when tracking a message from an unavailable 1:1 Chat while keeping file_ids", async () => {
    const targetGroup: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const command = vi.fn(async (name: string, _args?: unknown) => {
      if (name === "task_create") return { task: "t-1", message: "m-root", state: "draft" };
      return [];
    });
    const commands = { command } as unknown as Commands;
    const msgWithFile: Message = {
      ...message("Ship the updated checklist", "user", AT, "m-src"),
      file: "f-1",
    };

    const screen = view({
      conversationId: "c1",
      chat: {
        id: "c1",
        bot: "b1",
        owner: "u1",
        status: "idle",
        active_run: null,
        plan: null,
        bot_usable: false,
      },
      groups: [targetGroup],
      bots: [bot],
      messages: [msgWithFile],
      files: { "f-1": fileOf({ id: "f-1", name: "checklist.png", media_type: "image/png" }) },
      commands,
    });

    const bubbleText = screen.getByText("Ship the updated checklist");
    flush(() =>
      bubbleText.dispatchEvent(
        new MouseEvent("contextmenu", {
          bubbles: true,
          cancelable: true,
          button: 2,
          clientX: 30,
          clientY: 40,
        }),
      ),
    );
    const trackItem = await waitFor(() => {
      const found = document.body.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="promote"]',
      );
      if (!found) throw new Error("expected promote menu item");
      return found;
    });
    flush(() => fireEvent.click(trackItem));

    const destinationSelect = await waitFor(() => {
      const found = document.body.querySelector<HTMLSelectElement>('select[name="task_board"]');
      if (!found) throw new Error("expected destination select");
      return found;
    });
    flush(() => fireEvent.change(destinationSelect, { target: { value: "g1" } }));

    const saveBtn = await waitFor(() => {
      const found = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.getAttribute("type") === "submit" && !button.disabled,
      );
      if (!found) throw new Error("expected enabled create task submit button");
      return found;
    });
    flush(() => fireEvent.click(saveBtn));

    await waitFor(() => expect(command).toHaveBeenCalledWith("task_create", expect.any(Object)));
    const createCall = command.mock.calls.find(([name]) => name === "task_create");
    expect(createCall?.[1]).toMatchObject({
      group: "g1",
      file_ids: ["f-1"],
    });
    expect(createCall?.[1]).not.toHaveProperty("source_chat");
  });

  it("closes a blocking Group overlay before opening a threadRequest and clears the request only once opened", async () => {
    const group: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const root1 = message("Ship checkout", "user", AT, "m1");
    const command = vi.fn(async (name: string) => {
      if (name === "group_threads_list") return [];
      if (name === "task_list") return [];
      if (name === "group_thread_read") {
        return { root: root1, replies: [], status: "idle", active_run: null, plan: null };
      }
      if (name === "group_canvas_read") {
        return { content: "# Notes", version: 1, updated: AT, updated_by: "u1" };
      }
      return [];
    });
    const commands = { command } as unknown as Commands;
    const [threadRequest, setThreadRequest] = createSignal<{
      group: string;
      thread: string;
      request: number;
    } | null>(null);
    const onClearThreadRequest = vi.fn(() => setThreadRequest(null));

    const screen = view({
      conversationId: "g1",
      group,
      chat: null,
      bot: undefined,
      bots: [bot],
      messages: [root1],
      commands,
      threadRequest,
      onClearThreadRequest,
    });

    // Open the blocking Canvas overlay first via the header Canvas button.
    flush(() => fireEvent.click(screen.getByRole("button", { name: t("group.view.canvas") })));
    await waitFor(() => expect(document.body.querySelector('[role="dialog"]')).toBeTruthy());

    // Issue a threadRequest while Canvas is open: Canvas closes first, then Thread opens.
    flush(() => setThreadRequest({ group: "g1", thread: "m1", request: 1 }));

    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Reply in this Thread" })).toBeTruthy(),
    );
    expect(document.body.querySelector('[role="dialog"]')).toBeNull();
    expect(onClearThreadRequest).toHaveBeenCalledTimes(1);
  });

  it("refreshes 1:1 task_ref Cards only when taskEvents advances after mount and coalesces rapid bursts", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string, _args?: unknown) => {
        if (name === "task_show") {
          return {
            task: "t-live",
            group: "g1",
            root_message: "m-root",
            thread: "m-root",
            title: "Live title",
            owner: "u1",
            assignee: "b1",
            tags: [],
            needs: [],
            state: "completed",
            active_run: null,
            claimed_by: null,
            created: AT,
            changed_seq: 10,
          };
        }
        return {};
      });
      const commands = { command } as unknown as Commands;
      const taskRefMessage: Message = {
        ...message("", "bot", AT, "m-card"),
        card: {
          kind: "task_ref",
          input: {
            task: "t-live",
            group: "g1",
            thread: "m-root",
            title: "Initial title",
            state: "draft",
          },
        },
      };
      const [taskEvents, setTaskEvents] = createSignal(3);

      const screen = view({
        conversationId: "c1",
        messages: [taskRefMessage],
        commands,
        taskEvents,
      });

      // Mounting with pre-existing taskEvents > 0 must NOT trigger N+1 task_show.
      await vi.advanceTimersByTimeAsync(100);
      expect(command).not.toHaveBeenCalledWith("task_show", expect.anything());
      expect(screen.getByText("Initial title")).toBeTruthy();

      // A rapid burst of taskEvents advances coalesces into a single task_show call.
      flush(() => setTaskEvents(4));
      flush(() => setTaskEvents(5));
      flush(() => setTaskEvents(6));
      await vi.advanceTimersByTimeAsync(100);

      const showCalls = command.mock.calls.filter(([name]) => name === "task_show");
      expect(showCalls).toHaveLength(1);
      expect(showCalls[0]?.[1]).toEqual({ task: "t-live" });
      await waitFor(() => expect(screen.getByText("Live title")).toBeTruthy());
    } finally {
      vi.useRealTimers();
    }
  });
  it("offers a Reload action on the error banner for sync or unloaded errors and reports offline failure", async () => {
    const reload = vi.fn<() => Promise<boolean>>().mockResolvedValueOnce(false);
    const stuck = view({
      conversationLoaded: false,
      syncError: true,
      error: "The Space could not complete this request.",
      onReloadApp: reload,
    });

    const banner = stuck.getByRole("alert");
    expect(banner.textContent).toContain("The Space could not complete this request.");
    const retry = stuck.getByRole("button", { name: "Reload" });

    fireEvent.click(retry);
    await waitFor(() => {
      expect(reload).toHaveBeenCalledTimes(1);
      expect(banner.textContent).toContain("The reload did not finish. Try again.");
    });
    stuck.unmount();

    // A loaded conversation without syncError keeps a plain error banner with no page-reload button.
    const transient = view({
      conversationLoaded: true,
      syncError: false,
      error: "That action was refused.",
      onReloadApp: reload,
    });
    expect(transient.getByRole("alert").textContent).toContain("That action was refused.");
    expect(transient.queryByRole("button", { name: "Reload" })).toBeNull();
    transient.unmount();

    // A workspace read failure keeps its dedicated Retry action rather than switching to Reload.
    const retryWorkspace = vi.fn();
    const readFailed = view({
      conversationLoaded: false,
      readFailed: true,
      syncError: true,
      error: "This refresh did not finish.",
      onRetryWorkspace: retryWorkspace,
      onReloadApp: reload,
    });
    const retryBtn = readFailed.getByRole("button", { name: "Try again" });
    fireEvent.click(retryBtn);
    expect(retryWorkspace).toHaveBeenCalledTimes(1);
    expect(readFailed.queryByRole("button", { name: "Reload" })).toBeNull();
  });

  it("keeps Thread-internal Runs out of the Group main stream while preserving root Runs", () => {
    const group: Group = {
      id: "g1",
      name: "Team",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
      status: "working",
      active_runs: [
        { run: "r-root", bot: "b1", thread_id: "m1", status: "running" },
        { run: "r-thread-followup", bot: "b1", thread_id: "m1", status: "running" },
      ],
    } as unknown as Group;
    const rootMessage: Message = {
      ...message("Start review", "user", AT, "m1"),
      run: null,
      runs: ["r-root"],
    };
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      bots: [{ id: "b1", name: "Scout", owner: "u1" } as unknown as Bot],
      conversationId: "g1",
      messages: [rootMessage],
      activities: [
        {
          run: "r-root",
          bot: "b1",
          step: 2,
          actions: [
            {
              action: "a-root",
              step: 1,
              tool: "shell",
              status: "succeeded",
              summary: "Root check",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "r-thread-followup",
          bot: "b1",
          step: 36,
          actions: [
            {
              action: "a-thread",
              step: 36,
              tool: "shell",
              status: "succeeded",
              summary: "Thread work",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
      ],
    });

    // Root-anchored Run shows with full details; Thread-only follow-up stays out
    // of the Group main stream instead of duplicating in degraded observer mode.
    expect(screen.getByRole("button", { name: /Root check/ })).toBeTruthy();
    expect(screen.queryByText(/Step 36/)).toBeNull();
  });

  it("filters Thread runs stamped with threadId even when active_runs is empty and keeps rootRun visible", () => {
    const group = {
      id: "g1",
      name: "Team",
      owner: "u1",
      status: "working",
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "member" },
      ],
      active_runs: [],
    } as unknown as Group;
    const rootMessage: Message = {
      ...message("Start review", "user", AT, "m-root"),
      run: null,
      runs: [],
    };
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      bots: [{ id: "b1", name: "Scout", owner: "u1" } as unknown as Bot],
      conversationId: "g1",
      messages: [rootMessage],
      activities: [
        {
          run: "r-new-root",
          bot: "b1",
          step: 11,
          threadId: "m-root",
          rootRun: true,
          actions: [
            {
              action: "a-root",
              step: 11,
              tool: "shell",
              status: "running",
              summary: "New root work",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "r-thread-live",
          bot: "b1",
          step: 22,
          threadId: "m-root",
          actions: [
            {
              action: "a-live",
              step: 22,
              tool: "shell",
              status: "running",
              summary: "Live thread reply work",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "r-thread-failed",
          bot: "b1",
          step: 33,
          threadId: "m-root",
          failed: true,
          actions: [
            {
              action: "a-failed",
              step: 33,
              tool: "shell",
              status: "failed",
              summary: "Failed thread reply work",
              error: "timeout",
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: "timeout",
          usage: null,
        },
      ],
    });

    expect(screen.container.textContent).toContain("Step 11");
    expect(screen.container.textContent).not.toContain("Step 22");
    expect(screen.container.textContent).not.toContain("Step 33");
  });
});

describe("ChatView phone Group composer", () => {
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
    status: "idle",
    active_runs: [],
  };
  const voiceCommands = {
    command: vi.fn(async () => ({})),
    supportsVoiceInput: () => true,
    supportsVoiceSession: () => false,
  } as unknown as Commands;

  it("ends an empty phone Group composer at the microphone and swaps it for send when a draft exists", async () => {
    stubMatchMedia({ width: 390 });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      commands: voiceCommands,
      messages: [message("root", "user", "2026-01-01T09:00:00.000Z", "root")],
    });
    const form = () => {
      const found = screen.container.querySelector<HTMLFormElement>("form");
      if (!found) throw new Error("no composer form");
      return found;
    };
    expect(form().classList.contains("composer--group")).toBe(true);
    expect(screen.queryByRole("button", { name: "Send Message" })).toBeNull();
    expect(screen.getByRole("button", { name: "Dictate · Voice input" })).toBeTruthy();

    const input = screen.getByRole("combobox");
    flush(() => fireEvent.input(input, { target: { value: "Short draft" } }));
    expect(screen.queryByRole("button", { name: "Dictate · Voice input" })).toBeNull();
    expect(screen.getByRole("button", { name: "Send Message" })).toBeTruthy();
    expect(form().classList.contains("composer--composed")).toBe(false);

    // Typing @ alone opens the mention list; there is no separate @ button.
    expect(screen.queryByRole("button", { name: "Mention a User or Bot" })).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const mention = screen
      .getAllByRole("option")
      .find((candidate) => candidate.textContent?.includes("Scout"));
    if (!mention) throw new Error("no Scout mention in the phone Group composer");
    flush(() => fireEvent.click(mention));
    expect(input).toHaveProperty("value", "@Scout ");
  });

  it("keeps the Group draft on the compact pill until a newline or a wrap needs its own row", async () => {
    stubMatchMedia({ width: 390, queries: { "(max-width: 560px)": true } });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      commands: voiceCommands,
      messages: [message("root", "user", "2026-01-01T09:00:00.000Z", "root")],
    });
    const form = () => {
      const found = screen.container.querySelector<HTMLFormElement>("form");
      if (!found) throw new Error("no composer form");
      return found;
    };
    const input = screen.getByRole("combobox");
    flush(() => fireEvent.input(input, { target: { value: "One short line" } }));
    await waitFor(() => expect(form().classList.contains("composer--composed")).toBe(false));
    expect(form().classList.contains("composer--multiline")).toBe(false);

    flush(() => fireEvent.input(input, { target: { value: "First line\nSecond line" } }));
    await waitFor(() => expect(form().classList.contains("composer--multiline")).toBe(true));
    expect(form().classList.contains("composer--composed")).toBe(true);
  });

  it("expands a long Group draft up to the 900px Group phone breakpoint", async () => {
    stubMatchMedia({ width: 700 });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      commands: voiceCommands,
      messages: [message("root", "user", "2026-01-01T09:00:00.000Z", "root")],
    });
    const form = () => {
      const found = screen.container.querySelector<HTMLFormElement>("form");
      if (!found) throw new Error("no composer form");
      return found;
    };
    const input = screen.getByRole("combobox");
    flush(() => fireEvent.input(input, { target: { value: "First line\nSecond line" } }));
    await waitFor(() => expect(form().classList.contains("composer--multiline")).toBe(true));
    expect(form().classList.contains("composer--composed")).toBe(true);
  });
});

describe("ChatView Group credit banners and inline Unavailable deduplication", () => {
  const zeroCredit = {
    granted_micro_usd: 0,
    spent_micro_usd: 0,
    compute_spent_micro_usd: 0,
    model_spent_micro_usd: 0,
    remaining_micro_usd: 0,
    low_credit: false,
    exhausted: true,
    suspended: false,
    global_paused: false,
  };

  const depProvider: Provider = {
    id: "dep",
    protocol: "openai_responses",
    base_url: "https://dep.example/v1",
    vendor: null,
    scope: "deployment",
  };

  const freeDepModel: Model = {
    ...chatModel("dm-free", "Mini Free", true),
    provider: "dep",
    scope: "deployment",
    pricing: { input: 0, output: 0 },
  };

  const paidDepModel: Model = {
    ...chatModel("dm-paid", "Pro Paid", false),
    provider: "dep",
    scope: "deployment",
    pricing: { input: 2_500_000, output: 10_000_000 },
  };

  const spaceModel: Model = {
    ...chatModel("sm-1", "Space GPT", true),
    provider: "p1",
    scope: "space",
  };

  function quotaCommands(deploymentCredit: typeof zeroCredit): Commands {
    return {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: null,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            deployment_credit: deploymentCredit,
          };
        }
        if (name === "group_threads_list" || name === "task_list") return [];
        return {};
      }),
    } as unknown as Commands;
  }

  it("stays quiet in a Group Chat at 0 credits when Group Bots resolve to a Free Deployment Model", async () => {
    const screen = view({
      conversationId: "g1",
      bot: () => null,
      group: testGroup(),
      bots: [{ ...bot, model: null }],
      providers: [depProvider],
      models: [freeDepModel, paidDepModel],
      commands: quotaCommands(zeroCredit),
    });
    await Promise.resolve();
    flush();
    expect(screen.container.querySelector(".chat__quota-banner")).toBeNull();
  });

  it("stays quiet in a Group Chat on a BYOK Space Provider even when Deployment Models exist", async () => {
    const screen = view({
      conversationId: "g1",
      bot: () => null,
      group: testGroup(),
      bots: [{ ...bot, model: null }],
      providers: [...modelProviders, depProvider],
      models: [spaceModel, { ...freeDepModel, is_default: false }, paidDepModel],
      commands: quotaCommands({ ...zeroCredit, global_paused: true }),
    });
    await Promise.resolve();
    flush();
    expect(screen.container.querySelector(".chat__quota-banner")).toBeNull();
  });

  it("shows the Deployment banner in a Group Chat when a Group Bot is pinned to a blocked paid Deployment Model", async () => {
    const screen = view({
      conversationId: "g1",
      bot: () => null,
      group: testGroup(),
      bots: [{ ...bot, model: "dm-paid" }],
      providers: [depProvider],
      models: [freeDepModel, paidDepModel],
      commands: quotaCommands(zeroCredit),
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.creditUnfundedAdmin"),
      ),
    );
  });

  it("suppresses the duplicate inline Unavailable card while the top quota banner is shown and reveals it on dismiss", async () => {
    const paidDefault: Model = { ...paidDepModel, is_default: true };
    const screen = view({
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDefault],
      messages: [message("m1", "user", "2026-01-01T00:00:00.000Z", "Hello")],
      billingUrl: "https://neha.example/console/billing",
      onOpenModelsSettings: vi.fn(),
      commands: quotaCommands(zeroCredit),
    });

    await waitFor(() => expect(screen.container.querySelector(".chat__quota-banner")).toBeTruthy());
    // While the top quota banner is visible, the inline Unavailable card stays suppressed.
    expect(screen.container.querySelector('[data-chat-onboarding="model_unavailable"]')).toBeNull();

    // Dismissing the top banner reveals the inline Unavailable card as the single fallback voice.
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: t("chat.quotaBanner.dismiss") })),
    );
    await waitFor(() =>
      expect(
        screen.container.querySelector('[data-chat-onboarding="model_unavailable"]'),
      ).toBeTruthy(),
    );
    expect(screen.getByRole("button", { name: t("chat.onboarding.openModels") })).toBeTruthy();
    expect(screen.getByRole("link", { name: t("chat.quotaBanner.openBilling") })).toBeTruthy();
  });
});

describe("ChatView waiting jump capsule", () => {
  class TestIntersectionObserver implements IntersectionObserver {
    static all: TestIntersectionObserver[] = [];
    readonly root: Element | Document | null;
    readonly rootMargin = "0px";
    readonly scrollMargin = "0px";
    readonly thresholds = [0];
    readonly elements = new Set<Element>();
    private readonly callback: IntersectionObserverCallback;

    constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInit) {
      this.callback = callback;
      this.root = options?.root ?? null;
      TestIntersectionObserver.all.push(this);
    }

    observe(element: Element) {
      this.elements.add(element);
    }

    unobserve(element: Element) {
      this.elements.delete(element);
    }

    disconnect() {
      this.elements.clear();
    }

    takeRecords() {
      return [];
    }

    trigger(intersecting: boolean, ratio: number) {
      const entries = [...this.elements].map(
        (target) =>
          ({
            target,
            isIntersecting: intersecting,
            intersectionRatio: ratio,
            rootBounds: { width: 600, height: 400 },
            boundingClientRect: { width: 500, height: 120 },
          }) as unknown as IntersectionObserverEntry,
      );
      this.callback(entries, this);
    }
  }

  function approvalEntry(approval: Approval, conversation: Group | Chat): AttentionEntry {
    return {
      kind: "approval",
      approval,
      conversation,
      conversationId: conversation.id,
      bot: approval.bot,
      botName: "Scout",
      detail: "Shell command",
      waitingOn: "u1",
    };
  }

  it("hides while the card is fully on screen and jumps to its container without deciding", async () => {
    TestIntersectionObserver.all = [];
    vi.stubGlobal("IntersectionObserver", TestIntersectionObserver);
    const onDecide = vi.fn();
    const screen = view({
      status: "waiting",
      approvals: [firstUse],
      attentionEntries: [approvalEntry(firstUse, { id: "h1" } as Chat)],
      onDecide,
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-wait-card="a1"]')).toBeTruthy(),
    );
    expect(screen.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    const card = screen.container.querySelector<HTMLElement>('[data-wait-card="a1"]')!;
    const observer = await waitFor(() => {
      const found = TestIntersectionObserver.all.find((known) => known.elements.has(card));
      if (!found) throw new Error("no wait visibility observer");
      return found;
    });

    flush(() => observer.trigger(true, 1));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Approval needed" })).toBeNull(),
    );
    flush(() => observer.trigger(true, 0.5));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Approval needed" })).toBeTruthy(),
    );

    const scrolled: Element[] = [];
    const restore = mockScrollIntoView((target) => scrolled.push(target));
    try {
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Approval needed" })));
      await waitFor(() => expect(document.activeElement?.getAttribute("data-approval")).toBe("a1"));
      expect(scrolled.map((target) => target.getAttribute("data-approval"))).toContain("a1");
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restore();
    }
  });

  it("opens the target Thread and focuses its card container", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const onDecide = vi.fn();
      const approval: Approval = {
        ...firstUse,
        approval: "a-thread",
        chat: "g1",
        thread: "t1",
        acting: "u1",
      };
      const root = { ...message("Root", "user", "2026-01-01T00:00:00.000Z", "m1"), chat: "g1" };
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        messages: [root],
        commands: threadCommands(),
        groupApprovals: [approval],
        attentionEntries: [approvalEntry(approval, testGroup())],
        onDecide,
      });
      const jump = await waitFor(() => screen.getByRole("button", { name: "Approval needed" }));
      flush(() => fireEvent.click(jump));
      await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-approval")).toBe("a-thread"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restoreScroll();
    }
  });

  it("jumps back to the first of stacked private-Chat approvals", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const screen = view({
        status: "waiting",
        approvals: [firstUse, secondUse],
        attentionEntries: [
          approvalEntry(firstUse, { id: "h1" } as Chat),
          approvalEntry(secondUse, { id: "h1" } as Chat),
        ],
      });
      await waitFor(() =>
        expect(screen.container.querySelector('[data-wait-card="a1"]')).toBeTruthy(),
      );
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Next approval" })));
      await waitFor(() =>
        expect(screen.container.querySelector('[data-wait-card="a2"]')).toBeTruthy(),
      );
      const jump = await waitFor(() => screen.getByRole("button", { name: "2 waiting for you" }));
      flush(() => fireEvent.click(jump));
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a1"),
      );
      expect(screen.container.querySelector('[data-wait-card="a1"]')).toBeTruthy();
    } finally {
      restoreScroll();
    }
  });

  it("shares one phone slot between off-screen L1 and unread Threads", async () => {
    TestIntersectionObserver.all = [];
    vi.stubGlobal("IntersectionObserver", TestIntersectionObserver);
    stubMatchMedia({ width: 390 });
    const approval: Approval = { ...firstUse, chat: "g1", acting: "u1" };
    const root = { ...message("Root", "user", "2026-01-01T00:00:00.000Z", "m1"), chat: "g1" };
    const screen = view({
      mobile: true,
      conversationId: "g1",
      group: testGroup(),
      messages: [root],
      commands: threadCommands(),
      groupApprovals: [approval],
      attentionEntries: [approvalEntry(approval, testGroup())],
      unreadThreads: {
        "t-unread": {
          thread: "t-unread",
          root_preview: "Other topic",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T00:05:00.000Z",
          latest_author: { kind: "bot", id: "b1" },
          latest_preview: "Reply",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-offscreen-wait="true"]')).toBeTruthy(),
    );
    expect(screen.container.querySelector('[data-offscreen-unread-threads="true"]')).toBeNull();
    expect(
      screen.container.querySelectorAll("[data-offscreen-wait], [data-offscreen-unread-threads]"),
    ).toHaveLength(1);
    expect(screen.container.querySelector('[data-offscreen-wait="true"]')?.textContent).toContain(
      "Approval needed",
    );
    const card = screen.container.querySelector<HTMLElement>('[data-wait-card="a1"]')!;
    const observer = TestIntersectionObserver.all.find((known) => known.elements.has(card));
    if (!observer) throw new Error("no wait visibility observer");
    flush(() => observer.trigger(true, 1));
    await waitFor(() =>
      expect(screen.container.querySelector('[data-offscreen-unread-threads="true"]')).toBeTruthy(),
    );
    expect(screen.container.querySelector('[data-offscreen-wait="true"]')).toBeNull();
    expect(
      screen.container.querySelectorAll("[data-offscreen-wait], [data-offscreen-unread-threads]"),
    ).toHaveLength(1);
  });
});

describe("Group Board reading surface", () => {
  it("puts filter and create in the current-group bar, filters through a sheet, and restores the task row on return", async () => {
    stubMatchMedia({ width: 390 });
    const group = testGroup();
    const root: Message = {
      ...message("Ship the launch", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const task: TaskView = {
      task: "tk1",
      group: "g1",
      root_message: "m1",
      thread: "m1",
      title: "Ship the launch",
      owner: "u1",
      assignee: "b1",
      tags: ["design", "release"],
      needs: [],
      state: "in_progress",
      active_run: null,
      claimed_by: "b1",
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
    const thread: ThreadSummary = {
      thread: {
        id: "m1",
        chat: "g1",
        author: root.author,
        preview: root.text,
        created: root.at,
        created_seq: root.seq,
        reply_count: 1,
        latest: {
          author: { kind: "bot", id: "b1" },
          preview: "Latest reply",
          at: root.at,
          seq: "r1",
        },
        participants: [root.author, { kind: "bot", id: "b1" }],
        last_activity: root.at,
        last_activity_seq: "r1",
      },
      status: "idle",
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "task_list") return [task];
        if (name === "group_threads_list") return [thread];
        if (name === "conversation_read") return { messages: [root], has_more: false };
        if (name === "background_process_list") return { sessions: [] };
        if (name === "quota_status") return null;
        if (name === "group_show") return group;
        return {};
      }),
    } as unknown as Commands;
    requestGroupView("g1", "board");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [root],
      commands,
      mobile: true,
    });
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeTruthy());
    expect(screen.container.querySelector('[class~="chat__group-board-bar"]')).toBeNull();
    await waitFor(() => expect(screen.container.querySelector("[data-current]")).toBeTruthy());
    const current = screen.container.querySelector<HTMLElement>("[data-current]");
    const filterButton = screen.getByRole("button", { name: "Filter" });
    const createButton = screen.getByRole("button", { name: /Create Task/ });
    expect(filterButton).toBeTruthy();
    expect(createButton?.textContent).toContain("Create Task");
    expect(current?.querySelector("button[aria-haspopup='menu']")).toBeNull();

    flush(() => fireEvent.click(filterButton!));
    const sheet = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no board filter sheet");
      return found;
    });
    expect(sheet.textContent).toContain("Filter");
    expect(sheet.textContent).toContain("Assigned to");
    const design = [...sheet.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === "design",
    );
    if (!design) throw new Error("no design tag chip");
    flush(() => fireEvent.click(design));
    const apply = [...sheet.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === "Apply filters",
    );
    if (!apply) throw new Error("no apply filters button");
    flush(() => fireEvent.click(apply));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(filterButton?.getAttribute("aria-label")).toBe("Filtered");
    expect(filterButton?.getAttribute("data-filter-active")).toBe("true");
    const filterInfo = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-board-filter-info]");
      if (!found) throw new Error("no active filter row");
      return found;
    });
    expect(filterInfo.textContent).toContain("design");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Clear filters" })));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-board-filter-info]")).toBeNull(),
    );
    expect(filterButton?.getAttribute("aria-label")).toBe("Filter");
    const card = await waitFor(() => {
      const found = screen.container.querySelector<HTMLButtonElement>('[data-task="tk1"]');
      if (!found) throw new Error("no task card");
      return found;
    });
    expect(card.textContent).toContain("Ship the launch");
    expect(card.querySelector("[data-task-menu]")).toBeNull();

    flush(() => fireEvent.click(card));
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
    const back = screen.getByRole("button", { name: "Back to Board" });
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("tk1"));
  });

  function groupBoardCommands(
    threads: ThreadSummary[],
    tasks: TaskView[],
    messages: Message[] = [],
  ) {
    return {
      command: vi.fn(async (name: string) => {
        if (name === "task_list") return tasks;
        if (name === "group_threads_list") return threads;
        if (name === "conversation_read") return { messages, has_more: false };
        if (name === "background_process_list") return { sessions: [] };
        if (name === "quota_status") return null;
        if (name === "group_show") return testGroup();
        return {};
      }),
    } as unknown as Commands;
  }

  function waitingApprovalEntry(approval: Approval): AttentionEntry {
    const group = testGroup();
    return {
      kind: "approval",
      approval,
      conversation: group,
      conversationId: group.id,
      bot: approval.bot,
      botName: "Scout",
      detail: "Shell command",
      waitingOn: "u1",
    };
  }

  function boardTask(thread: string, state: TaskView["state"] = "in_progress"): TaskView {
    return {
      task: `tk-${thread}`,
      group: "g1",
      root_message: thread,
      thread,
      title: "Ship the launch",
      owner: "u1",
      assignee: "b1",
      tags: [],
      needs: [],
      state,
      active_run: null,
      claimed_by: "b1",
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
  }

  function threadSummary(thread: string, preview: string, root: Message): ThreadSummary {
    return {
      thread: {
        id: thread,
        chat: "g1",
        author: root.author,
        preview,
        created: root.at,
        created_seq: root.seq,
        reply_count: 1,
        participants: [root.author],
        last_activity: root.at,
        last_activity_seq: root.seq,
      },
      status: "idle",
    };
  }

  it("closes an open Board Thread when switching views without stealing focus back to a list row", async () => {
    const group = testGroup();
    const root: Message = {
      ...message("Ship the launch", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const thread = threadSummary("t1", "Ship the launch", root);
    requestGroupView("g1", "board");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [root],
      commands: groupBoardCommands([thread], [boardTask("m1")], [root]),
    });
    const card = await waitFor(() => {
      const found = screen.container.querySelector<HTMLButtonElement>('[data-task="tk-m1"]');
      if (!found) throw new Error("no board task card");
      return found;
    });
    flush(() => fireEvent.click(card));
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
    const threadsSwitch = screen.getByRole("button", { name: /Threads/ });
    flush(() => fireEvent.click(threadsSwitch));
    await waitFor(() =>
      expect(screen.container.querySelector("#group-threads-panel")).toBeTruthy(),
    );
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
    await waitFor(() =>
      expect(screen.container.querySelector('[data-thread-id="t1"]')).toBeTruthy(),
    );
    await waitFor(() => expect(document.activeElement?.getAttribute("data-thread-id")).toBeNull());
    expect(document.activeElement?.closest("#group-threads-panel")).toBeNull();
  });

  it("focuses a Board task's waiting approval card when opened from the Board", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const group = testGroup();
      const root: Message = {
        ...message("Ship the launch", "user", "2026-01-01T09:00:00.000Z", "m1"),
        chat: "g1",
      };
      const approval: Approval = {
        ...firstUse,
        approval: "a-board",
        chat: "g1",
        thread: "m1",
        acting: "u1",
      };
      const onDecide = vi.fn();
      requestGroupView("g1", "board");
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands: groupBoardCommands([], [boardTask("m1")], [root]),
        groupApprovals: [approval],
        attentionEntries: [waitingApprovalEntry(approval)],
        onDecide,
      });
      const card = await waitFor(() => {
        const found = screen.container.querySelector<HTMLButtonElement>('[data-task="tk-m1"]');
        if (!found) throw new Error("no board task card");
        return found;
      });
      flush(() => fireEvent.click(card));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a-board"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restoreScroll();
    }
  });

  it("focuses a Thread directory L1 card, restores row focus on close, and leaves focus to the composer from the stub", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const group = testGroup();
      const root: Message = {
        ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "m1"),
        chat: "g1",
      };
      const thread = threadSummary("t1", "Kickoff notes", root);
      const approval: Approval = {
        ...firstUse,
        approval: "a-thread",
        chat: "g1",
        thread: "t1",
        acting: "u1",
      };
      const onDecide = vi.fn();
      requestGroupView("g1", "threads");
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands: groupBoardCommands([thread], [], [root]),
        groupApprovals: [approval],
        attentionEntries: [waitingApprovalEntry(approval)],
        onDecide,
      });
      const row = await waitFor(() => {
        const found = screen.container.querySelector<HTMLButtonElement>('[data-thread-id="t1"]');
        if (!found) throw new Error("no thread row");
        return found;
      });
      flush(() => fireEvent.click(row));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a-thread"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();

      flush(() => fireEvent.click(screen.getByRole("button", { name: "Close Thread" })));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-thread-id")).toBe("t1"),
      );

      flush(() => fireEvent.click(row));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      const stub = screen.container.querySelector<HTMLButtonElement>("#group-composer-stub button");
      if (!stub) throw new Error("no composer stub");
      flush(() => fireEvent.click(stub));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
      await waitFor(() =>
        expect(document.activeElement?.closest("[class~='composer']")).toBeTruthy(),
      );
      expect(document.activeElement?.getAttribute("data-thread-id")).toBeNull();
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restoreScroll();
    }
  });
});
