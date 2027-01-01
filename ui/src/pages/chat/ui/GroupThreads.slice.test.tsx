// Slice tests for Group view switching (Stream/Threads/Board), Threads directory
// loading/errors/retries, ThreadView composer/drafts/in-flight sends/upload
// recovery & abort, rich Thread messages, Thread audience approvals/questions/
// subagents, and compact/mobile overlay history — mounted on `ChatPage` +
// `createFakeSpace()`.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  ApprovalAudienceView,
  Author,
  Commands,
  Computer,
  FileSummary,
  Group,
  Message,
  Model,
  Provider,
  RecordEvent,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { api } from "@/shared/http";
import { projectAttentionGroups } from "@/shared/lib/domain";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import {
  appCard,
  appFile,
  appHtml,
  createFakeSpace,
  type FakeSpace,
  fileOf,
  pageOf,
} from "@/test/fakeSpace";
import { createChatRuntime } from "../model/runtime";
import { type ChatState, emptyChatState } from "../model/store";
import type { ChatPageDeps, ChatShellPorts } from "../model/surface";
import ChatPage from "./ChatPage";

const disposers: (() => void)[] = [];

afterEach(async () => {
  cleanup();
  for (const dispose of disposers.splice(0)) dispose();
  for (let turn = 0; turn < 3; turn += 1) {
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
  forgetShortcutLayers();
  document.body.replaceChildren();
  localStorage.clear();
  history.replaceState(null, "", "/");
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
  };
}

function groupMessage(
  id: string,
  text: string,
  author: "user" | "bot",
  member: string,
  at = "2026-01-01T09:00:00.000Z",
): Message {
  return {
    id,
    chat: "g1",
    author: { kind: author, id: member },
    acting: author === "bot" ? "u1" : null,
    text,
    at,
    seq: id,
    run: null,
    runs: [],
    mentions: [],
    all_bots: false,
    file: null,
  };
}

function groupThread(preview = "Kickoff notes", id = "t1"): ThreadSummary {
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: "u3" },
      preview,
      created: "2026-01-01T09:00:00.000Z",
      created_seq: "1",
      reply_count: 3,
      participants: [{ kind: "user", id: "u3" }],
      last_activity: "2026-01-01T09:05:00.000Z",
      last_activity_seq: "4",
    },
    status: "idle",
  };
}

function threadSummaryOf(
  root: Message,
  overrides: Partial<ThreadSummary["thread"]> = {},
): ThreadSummary {
  return {
    thread: {
      id: root.id,
      chat: root.chat,
      author: root.author,
      preview: root.text,
      created: root.at,
      created_seq: root.seq,
      reply_count: 0,
      participants: [root.author],
      last_activity: root.at,
      last_activity_seq: root.seq,
      ...overrides,
    },
    status: "idle",
  };
}

function groupTaskFixture(root = "t1"): TaskView {
  return {
    task: "tk1",
    group: "g1",
    root_message: root,
    thread: root,
    title: "Ship the launch",
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "1",
  };
}

async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

interface ThreadSliceOptions {
  group?: Group;
  groups?: Group[];
  messages?: Message[];
  mobile?: boolean;
  setup?: (space: FakeSpace, fake: ReturnType<typeof createFakeSpace>) => void;
}

async function mountGroupThreads(options: ThreadSliceOptions = {}) {
  const fake = createFakeSpace();
  const { space } = fake;
  const primaryGroup = options.group ?? groupFixture();
  space.extraBots = [
    space.otherBot,
    ...space.extraBots.filter((bot) => bot.id !== space.otherBot.id),
  ];
  space.groups = options.groups ?? [primaryGroup];
  space.groupMessages = options.messages ?? [];
  options.setup?.(space, fake);

  const viewport = stubMatchMedia({ width: options.mobile ? 390 : 1024, theme: "light" });
  const commands = fake.createCommands() as unknown as Commands;
  const [account] = createSignal<Account>(space.account as Account);
  const [providers, setProviders] = createSignal<Provider[]>(space.providers);
  const [models, setModels] = createSignal<Model[]>(space.models);
  const [workspace, setWorkspace] = createSignal<"opening" | "ready" | "failed">("ready");
  const [readFailed, setReadFailed] = createSignal(false);
  const [errorText, setErrorText] = createSignal<string | null>(null);
  const [isMobile, setIsMobile] = createSignal(options.mobile ?? false);
  const [taskEvents, setTaskEvents] = createSignal(0);
  const [peopleEvents, setPeopleEvents] = createSignal(0);
  const [chatState, setChatState] = createStore<ChatState>(emptyChatState());

  const updateChat = (patch: Partial<ChatState>) => {
    setChatState((draft) => {
      for (const [key, value] of Object.entries(patch)) {
        (draft as unknown as Record<string, unknown>)[key] = value;
      }
    });
  };
  const updateShell = (patch: {
    error?: unknown;
    models?: Model[];
    providers?: Provider[];
    readFailed?: boolean;
    workspace?: "opening" | "ready" | "failed";
  }) => {
    if ("error" in patch) setErrorText(patch.error ? String(patch.error) : null);
    if (patch.models) setModels(patch.models);
    if (patch.providers) setProviders(patch.providers);
    if (patch.readFailed !== undefined) setReadFailed(patch.readFailed);
    if (patch.workspace) setWorkspace(patch.workspace);
  };

  let recordFeed!: ReturnType<typeof createRecordFeed>;
  let runtime!: ReturnType<typeof createChatRuntime>;

  const view = render(() => {
    runtime = createChatRuntime({
      account,
      adoptVaultEntries: () => {},
      chatState,
      commands,
      errorText,
      isMobile,
      providers,
      readComputers: async () => (await commands.command("computer_list")) as Computer[],
      remember: () => {},
      screenOf: () => ({ chat: chatState.activeGroup?.id ?? chatState.activeChat?.id ?? null }),
      setChatState,
      setLibraryEvents: () => {},
      setPeopleEvents,
      setProviderEvents: () => {},
      setComputerEvents: () => {},
      setTaskEvents,
      setBoardEvents: () => {},
      setBoardContentEvents: () => {},
      isBoardConversation: () => false,
      setView: () => {},
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat,
      updateSettings: () => {},
      updateShell,
      view: () => "chats",
      record: () => recordFeed,
    });
    recordFeed = createRecordFeed(runtime.recordHooks);

    const deps: ChatPageDeps = {
      runtime,
      chat: chatState,
      setChat: setChatState,
      commands,
      inFlightMode: () => "steer",
      vaultEntries: () => [],
      boards: () => [],
      account,
      attentionGroups: () =>
        projectAttentionGroups({
          entries: runtime.attentionEntries(),
          outcomes: chatState.recentOutcomes,
          boards: [],
          groups: chatState.groups,
          account: account(),
        }),
      taskEvents,
      threadRequest: () => null,
      providerBusy: () => false,
      saveChatBotModel: async () => true,
      previewProvider: async () => ({
        protocol: "openai_responses" as const,
        base_url: "",
        metadata_vendor: null,
        discovery_mode: "discover" as const,
        default_model: null,
        models: [],
      }),
      testProvider: async () => ({ ok: true, status: "ok" as const, latency_ms: 1 }),
    };

    const shell: ChatShellPorts = {
      soloLocal: () => false,
      publicPagesEnabled: () => false,
      templateLinks: {
        statusOf: () => undefined,
        refresh: async () => {},
      },
      session: { account },
      workspace: {
        state: workspace,
        readFailed,
        error: errorText,
        retry: () => {},
        recheck: async () => {},
        models,
        providers,
      },
      frame: {
        chatView: () => true,
        showChat: () => chatState.activeChat !== null || chatState.activeGroup !== null,
        chatSurface: () => true,
      },
      viewport: {
        isMobile,
        isWide: () => !isMobile(),
      },
      pane: {
        layout: () => ({
          viewport: isMobile() ? 390 : 1024,
          roster: isMobile() ? 0 : 280,
          rosterCollapsed: false,
          panel: 0,
          panelPlacement: "hidden",
          chat: isMobile() ? 390 : 744,
        }),
        setPanelVisible: () => {},
        setRosterCollapsed: () => {},
      },
      overview: {
        open: () => false,
        onOpen: () => {},
        onClose: () => {},
      },
      surfaces: {
        failure: <div />,
        resizer: () => <div />,
      },
      navigate: {
        openBotPanel: () => {},
        onCreatedBot: () => {},
        onCreateBoard: () => {},
        onOpenBoardTask: () => {},
        onOpenRun: () => {},
        onOpenPlan: () => {},
        onOpenPlugins: () => {},
        onOpenModelsSettings: () => {},
        onOpenPersonalModelsSettings: () => {},
        onOpenApprovalsSettings: () => {},
        onAutomations: () => {},
        onOpenComputers: () => {},
        onOpenAttentionSheet: () => {},
        peopleEvents,
        onOpenAction: () => null,
        onGroupSettings: () => {},
        groupMembersRequest: () => null,
        clearGroupMembersRequest: () => {},
        templateSharePrompt: () => null,
        clearTemplateSharePrompt: () => {},
        onTemplateImported: () => {},
      },
    };

    return <ChatPage deps={deps} shell={shell} />;
  });

  disposers.push(() => {
    runtime.dispose();
    recordFeed.resetSession();
    viewport.clearListeners();
  });

  await recordFeed.loadWorkspace(false);
  await runtime.refreshComputers();
  await runtime.refreshAttention();
  await recordFeed.startFollowing();
  await runtime.selectGroup(primaryGroup);
  await waitFor(() =>
    expect(
      screen.getByRole("button", { name: `Open members of ${primaryGroup.name}` }),
    ).toBeTruthy(),
  );
  await drain();

  const emit = (kind: string, data: Record<string, unknown>, author?: Author) => {
    space.seq += 1;
    space.handlers?.onEvent?.({
      seq: String(space.seq),
      kind,
      version: 1,
      at: "2026-01-01T00:00:00.000Z",
      author: author ?? { kind: "bot", id: space.bot.id },
      acting: space.account.id,
      data,
    } as unknown as RecordEvent);
  };

  return { view, space, fake, runtime, chatState, setIsMobile, viewport, emit };
}

function groupViewControl(
  container: HTMLElement,
  name: "stream" | "threads" | "board",
): HTMLButtonElement | null {
  const control = container.querySelector<HTMLFieldSetElement>('[aria-label="Group view"]');
  return control?.querySelector<HTMLButtonElement>(`[data-value="${name}"]`) ?? null;
}

function headerGroupMore(name = "Launch"): HTMLButtonElement {
  return screen.getByRole<HTMLButtonElement>("button", { name: `More actions for ${name}` });
}

async function openThreadsView(container: HTMLElement, name = "Launch"): Promise<HTMLElement> {
  const direct = groupViewControl(container, "threads");
  if (direct) {
    flush(() => fireEvent.click(direct));
  } else {
    flush(() => fireEvent.click(headerGroupMore(name)));
    const item = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-group-action="threads"]');
      if (!found) throw new Error("no Threads menu item");
      return found;
    });
    flush(() => fireEvent.click(item));
  }
  return waitFor(() => {
    const found = container.querySelector<HTMLElement>(`[aria-label="Threads of ${name}"]`);
    if (!found) throw new Error("no Threads directory");
    return found;
  });
}

function openThreadFromStream(container: HTMLElement, message?: string): void {
  const stream = container.querySelector<HTMLElement>("#group-stream-panel") ?? container;
  const scope = message
    ? stream.querySelector<HTMLElement>(`article[data-message="${message}"]`)
    : stream;
  if (!scope) throw new Error(`no message ${message} in stream`);
  const opener =
    scope.querySelector<HTMLButtonElement>("button[data-thread-state]") ??
    within(scope).queryByRole<HTMLButtonElement>("button", { name: /^Reply to / });
  if (opener) {
    flush(() => fireEvent.click(opener));
    return;
  }
  // A phone Group row has no visible Reply key: its keyboard/AT trigger opens
  // the same Sheet a long press does, and Reply is the first quick action.
  const trigger = within(scope).queryByRole<HTMLButtonElement>("button", {
    name: /message actions:/i,
  });
  if (trigger) {
    flush(() => fireEvent.click(trigger));
    const reply = document.querySelector<HTMLButtonElement>('[data-message-menu-action="reply"]');
    if (reply) {
      flush(() => fireEvent.click(reply));
      return;
    }
  }
  throw new Error("no Thread opener in the Group stream");
}

function threadPane(container: HTMLElement): HTMLElement {
  const found = container.querySelector<HTMLElement>("#thread-pane");
  if (!found) throw new Error("no #thread-pane");
  return found;
}

function threadComposerInput(container: HTMLElement): HTMLTextAreaElement {
  return within(threadPane(container)).getByRole<HTMLTextAreaElement>("combobox");
}

function threadComposerForm(container: HTMLElement): HTMLFormElement {
  const form = threadComposerInput(container).closest("form");
  if (!form) throw new Error("no Thread composer form");
  return form;
}

function replyInThread(container: HTMLElement, messageId: string): void {
  const article = threadPane(container).querySelector<HTMLElement>(
    `article[data-message="${messageId}"]`,
  );
  if (!article) throw new Error(`no message ${messageId} in ThreadView`);
  const button =
    within(article).queryByRole<HTMLButtonElement>("button", { name: /^Reply to / }) ??
    within(article).getByRole<HTMLButtonElement>("button", { name: "Reply" });
  flush(() => fireEvent.click(button));
}

describe("Group views, Threads directory, and ThreadView slices", () => {
  it("lists Group Threads with their preview, replies, status, and participants", async () => {
    const threads: ThreadSummary[] = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: { kind: "user", id: "u3" },
          preview: "Kickoff notes",
          created: "2026-01-01T09:00:00.000Z",
          created_seq: "1",
          reply_count: 3,
          latest: {
            author: { kind: "bot", id: "b1" },
            preview: "The latest reply preview",
            at: "2026-01-01T09:05:00.000Z",
            seq: "4",
          },
          participants: [
            { kind: "user", id: "u3" },
            { kind: "bot", id: "b1" },
          ],
          last_activity: "2026-01-01T09:05:00.000Z",
          last_activity_seq: "4",
        },
        status: "working",
      },
    ];
    const { view, space } = await mountGroupThreads({
      setup: (s) => {
        s.groupThreads = threads;
      },
    });
    const sheet = await openThreadsView(view.container);
    expect(sheet.getAttribute("role")).toBeNull();

    await waitFor(() => expect(sheet.textContent).toContain("Kickoff notes"));
    expect(space.frames).toContainEqual({ name: "group_threads_list", args: { group: "g1" } });
    expect(sheet.textContent).toContain("The latest reply preview");
    expect(sheet.textContent).toContain("Working");
    const row = sheet.querySelector<HTMLButtonElement>('button[data-thread-id="t1"]');
    expect(row?.getAttribute("aria-label")).toContain("Kickoff notes");
    expect(row?.getAttribute("aria-label")).not.toContain("3 replies");
    expect(sheet.textContent).not.toContain("3 replies");
  });

  it("opens a Thread and reads its replies without flattening the Group stream", async () => {
    const root = groupMessage("t1", "Kickoff notes", "user", "u3");
    const reply: Message = {
      ...groupMessage("r1", "Thread reply", "bot", "b1"),
      thread_id: "t1",
    };
    const { view, space } = await mountGroupThreads({
      messages: [root, reply],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: { kind: "user", id: "u3" },
              preview: "Kickoff notes",
              created: "2026-01-01T09:00:00.000Z",
              created_seq: "1",
              reply_count: 1,
              participants: [{ kind: "user", id: "u3" }],
              last_activity: "2026-01-01T09:05:00.000Z",
              last_activity_seq: "2",
            },
            status: "idle",
          },
        ];
      },
    });
    expect(view.container.querySelector("#group-stream-panel")?.textContent).not.toContain(
      "Thread reply",
    );
    const sheet = await openThreadsView(view.container);
    await waitFor(() => expect(sheet.textContent).toContain("Kickoff notes"));
    flush(() =>
      fireEvent.click(sheet.querySelector<HTMLButtonElement>('button[data-thread-id="t1"]')!),
    );
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Thread reply"));
    expect(space.frames).toContainEqual({
      name: "conversation_read",
      args: { conversation: "g1", thread: "t1", limit: 50 },
    });
  });

  it("opens every Group on its message stream and keeps Threads on demand", async () => {
    const first = { ...groupFixture(), id: "g1", name: "Launch" };
    const second = { ...groupFixture(), id: "g2", name: "Second" };
    const { view, runtime } = await mountGroupThreads({
      group: first,
      groups: [first, second],
    });
    await openThreadsView(view.container, "Launch");
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBe("threads");
    flush(() => fireEvent.click(groupViewControl(view.container, "stream")!));
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeNull(),
    );
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBeNull();

    await runtime.selectGroup(second);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Second" })).toBeTruthy(),
    );
    expect(view.container.querySelector('[aria-label="Threads of Second"]')).toBeNull();
    expect(view.container.querySelector("#group-stream-panel")).toBeTruthy();

    await runtime.selectGroup(first);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Launch" })).toBeTruthy(),
    );
    expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeNull();
    expect(view.container.querySelector("#group-stream-panel")).toBeTruthy();
  });

  it("shows the view switch progressively and remembers Threads per account and Group", async () => {
    const first = { ...groupFixture(), id: "g1", name: "Launch" };
    const second = { ...groupFixture(), id: "g2", name: "Second" };
    const { view, runtime } = await mountGroupThreads({
      group: first,
      groups: [first, second],
      messages: [groupMessage("t1", "Topic one", "user", "u1")],
      setup: (s) => {
        s.groupThreads = [groupThread("Topic one", "t1")];
      },
    });
    const control = await waitFor(() => {
      const found = view.container.querySelector<HTMLFieldSetElement>('[aria-label="Group view"]');
      if (!found) throw new Error("no Group view switch");
      return found;
    });
    expect(
      [...control.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual(["Chat", "Threads"]);
    expect(control.querySelector('[data-value="board"]')).toBeNull();

    flush(() => fireEvent.click(headerGroupMore("Launch")));
    await waitFor(() => expect(document.querySelector('[data-group-action="board"]')).toBeTruthy());
    expect(document.querySelector('[data-group-action="threads"]')).toBeNull();
    flush(() =>
      fireEvent.click(control.querySelector<HTMLButtonElement>('[data-value="threads"]')!),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy(),
    );
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBe("threads");

    await runtime.selectGroup(second);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Second" })).toBeTruthy(),
    );
    expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeNull();
    expect(view.container.querySelector('[aria-label="Group view"]')).toBeNull();

    await runtime.selectGroup(first);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Launch" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy(),
    );
  });

  it("reopens a quiet Group on remembered Threads before its Task read lands", async () => {
    localStorage.setItem("neha.group.view.u1:g1", "threads");
    let release!: () => void;
    const { view } = await mountGroupThreads({
      setup: (s) => {
        s.groupThreads = [];
        release = s.holdCommand("task_list");
      },
    });
    try {
      await waitFor(() =>
        expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy(),
      );
      const control = view.container.querySelector<HTMLFieldSetElement>(
        '[aria-label="Group view"]',
      )!;
      expect(
        [...control.querySelectorAll("button")].map((button) => button.textContent?.trim()),
      ).toEqual(["Chat", "Threads"]);
    } finally {
      release();
    }
  });

  it("restores Board only after active Tasks confirm and falls back to stream without them", async () => {
    localStorage.setItem("neha.group.view.u1:g1", "board");
    const first = await mountGroupThreads();
    await waitFor(() =>
      expect(first.view.container.querySelector("#group-stream-panel")).toBeTruthy(),
    );
    expect(first.view.container.querySelector("#group-board-panel")).toBeNull();
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBeNull();
    first.view.unmount();

    localStorage.setItem("neha.group.view.u1:g1", "board");
    const restored = await mountGroupThreads({
      messages: [groupMessage("m1", "Ship it", "user", "u1")],
      setup: (s) => {
        s.tasks = [groupTaskFixture("m1")];
      },
    });
    await waitFor(() =>
      expect(restored.view.container.querySelector("#group-board-panel")).toBeTruthy(),
    );
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBe("board");
    const control = restored.view.container.querySelector<HTMLFieldSetElement>(
      '[aria-label="Group view"]',
    )!;
    expect(
      [...control.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual(["Chat", "Threads", "Board"]);
    flush(() => fireEvent.click(headerGroupMore("Launch")));
    await waitFor(() => expect(document.querySelector('[data-group-action="mute"]')).toBeTruthy());
    expect(document.querySelector('[data-group-action="board"]')).toBeNull();
    expect(document.querySelector('[data-group-action="threads"]')).toBeNull();
  });

  it("sends a new Thread from the Threads composer without leaving Threads and folds to a stub beside an open Thread", async () => {
    const root = groupMessage("t1", "Existing topic", "user", "u1");
    const { view, space } = await mountGroupThreads({
      messages: [root],
      setup: (s) => {
        s.groupThreads = [groupThread("Existing topic", "t1")];
      },
    });
    await openThreadsView(view.container);
    const input = screen.getByRole<HTMLTextAreaElement>("combobox", {
      name: "Start a new Thread…",
    });
    expect(input.getAttribute("placeholder")).toBe("Start a new Thread…");
    const threadReadsBefore = space.frames.filter(
      (frame) => frame.name === "group_threads_list",
    ).length;
    flush(() => fireEvent.input(input, { target: { value: "Brand new topic" } }));
    fireEvent.submit(input.closest("form")!);
    await waitFor(() => expect(space.sent).toContainEqual({ chat: "g1", text: "Brand new topic" }));
    expect(space.sent.at(-1)).not.toHaveProperty("reply_to");
    expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy();
    expect(groupViewControl(view.container, "threads")?.getAttribute("aria-pressed")).toBe("true");
    await waitFor(() =>
      expect(
        space.frames.filter((frame) => frame.name === "group_threads_list").length,
      ).toBeGreaterThan(threadReadsBefore),
    );

    const row = view.container.querySelector<HTMLButtonElement>('[data-thread-id="t1"]')!;
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    const stub = view.container.querySelector<HTMLElement>("#group-composer-stub")!;
    expect(stub.textContent).toContain("Start a new Thread");
    expect(stub.querySelector("button")?.getAttribute("aria-label")).toBe(
      "Return to Threads and edit the new Thread",
    );
    const composerWrap = view.container.querySelector<HTMLElement>("[inert]")!;
    expect(composerWrap.hasAttribute("inert")).toBe(true);
    expect(composerWrap.getAttribute("class")).toContain("chat__group-composer--hidden");

    flush(() => fireEvent.click(stub.querySelector<HTMLButtonElement>("button")!));
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    const composerInput = screen.getByRole<HTMLTextAreaElement>("combobox", {
      name: "Start a new Thread…",
    });
    flush(() => fireEvent.input(composerInput, { target: { value: "Half-written topic" } }));
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-thread-id="t1"]')!),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    const draftStub = view.container.querySelector<HTMLElement>("#group-composer-stub")!;
    expect(draftStub.textContent).toContain("Thread draft");
    expect(draftStub.textContent).toContain("Half-written topic");
    expect(draftStub.querySelector("button")?.getAttribute("aria-label")).toBe(
      "Return to Threads and continue the draft",
    );
  });

  it("hides an empty Thread summary until that Thread has a reply or a draft", async () => {
    const root = groupMessage("t1", "Quiet Thread", "user", "u1");
    const { view } = await mountGroupThreads({
      messages: [root],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    await waitFor(() =>
      expect(
        within(view.container.querySelector<HTMLElement>('article[data-message="t1"]')!).getByRole(
          "button",
          { name: /^Reply to / },
        ),
      ).toBeTruthy(),
    );
    expect(view.container.querySelector("button[data-thread-state]")).toBeNull();

    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "Unsent reply" } }),
    );
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    const summary = view.container.querySelector<HTMLButtonElement>("button[data-thread-state]")!;
    expect(summary.textContent).toContain("Draft");
    expect(summary.textContent).not.toContain("0 reply");
  });

  it("keeps a refused Threads read apart from an empty list and retries it", async () => {
    const { view, space } = await mountGroupThreads({
      setup: (s) => {
        s.refuse.group_threads_list = new Error("the Space failed");
      },
    });
    const threads = await openThreadsView(view.container);

    await waitFor(() => expect(threads.querySelector('[role="alert"]')).toBeTruthy());
    expect(threads.textContent).toContain("The Space cannot complete this request.");
    expect(threads.textContent).not.toContain("No Threads yet.");

    delete space.refuse.group_threads_list;
    flush(() => fireEvent.click(within(threads).getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(threads.textContent).toContain("No Threads yet."));
  });

  it("keeps the Threads it read when a later read is refused", async () => {
    const { view, space } = await mountGroupThreads({
      setup: (s) => {
        s.groupThreads = [groupThread()];
      },
    });
    const threads = await openThreadsView(view.container);
    await waitFor(() => expect(threads.textContent).toContain("Kickoff notes"));

    space.refuse.group_threads_list = new Error("the Space failed");
    flush(() =>
      fireEvent.click(threads.querySelector<HTMLButtonElement>('button[data-thread-id="t1"]')!),
    );
    await waitFor(() => expect(threads.querySelector('[role="alert"]')).toBeTruthy());
    expect(threads.textContent).toContain("Kickoff notes");
  });

  it("keeps a known-empty Threads list clear of the first-read wait", async () => {
    const { view, space, emit } = await mountGroupThreads();
    const threads = await openThreadsView(view.container);
    await waitFor(() => expect(threads.textContent).toContain("No Threads yet."));

    const release = space.holdCommand("group_threads_list");
    try {
      space.groupThreads = [groupThread()];
      emit("neha.group.state_changed", { group: "g1", status: "working" });
      await drain();
      expect(threads.textContent).toContain("No Threads yet.");
      expect(threads.querySelector('[role="status"]')).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(threads.textContent).toContain("Kickoff notes"));
  });

  it("keeps Stream roots oldest-first with their count and no reply preview", async () => {
    const first = groupMessage("t1", "First root", "user", "u1");
    const second = groupMessage("t2", "Second root", "user", "u3");
    const reply = { ...groupMessage("r1", "Newest reply", "bot", "b1"), thread_id: "t1" };
    const { view } = await mountGroupThreads({
      messages: [first, second, reply],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t2",
              chat: "g1",
              author: second.author,
              preview: second.text,
              created: second.at,
              created_seq: second.seq,
              reply_count: 0,
              participants: [second.author],
              last_activity: second.at,
              last_activity_seq: second.seq,
            },
            status: "idle",
          },
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: first.author,
              preview: first.text,
              created: first.at,
              created_seq: first.seq,
              reply_count: 1,
              latest: {
                author: reply.author,
                preview: reply.text,
                at: reply.at,
                seq: reply.seq,
              },
              participants: [first.author, reply.author],
              last_activity: reply.at,
              last_activity_seq: reply.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    expect(
      [...view.container.querySelectorAll<HTMLElement>("article[data-message]")].map(
        (row) => row.dataset.message,
      ),
    ).toEqual(["t1", "t2"]);
    const root = view.container.querySelector<HTMLElement>('article[data-message="t1"]')!;
    expect(root.textContent).not.toContain("Newest reply");
    expect(root.textContent).toContain("1 reply");
    expect(view.container.querySelector('article[data-message="r1"]')).toBeNull();
  });

  it("replies in ThreadView through the Group composer and keeps the Thread open", async () => {
    const root = groupMessage("t1", "Kickoff notes", "user", "u3");
    const reply = { ...groupMessage("r1", "First reply", "bot", "b1"), thread_id: "t1" };
    const { view, space } = await mountGroupThreads({
      messages: [root, reply],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 1,
              latest: {
                author: reply.author,
                preview: reply.text,
                at: reply.at,
                seq: reply.seq,
              },
              participants: [root.author, reply.author],
              last_activity: reply.at,
              last_activity_seq: reply.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("First reply"));
    const pane = threadPane(view.container);
    expect(pane.querySelector('input[type="file"]')).toBeTruthy();
    expect(within(pane).queryByRole("button", { name: "Mention a Member or Bot" })).toBeNull();

    const input = threadComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const listbox = within(pane).getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /Scout/ })));
    expect(input.value).toBe("@Scout ");
    flush(() => fireEvent.input(input, { target: { value: `${input.value}A Thread reply` } }));
    expect(input.value).toBe("@Scout A Thread reply");
    fireEvent.submit(threadComposerForm(view.container));

    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@Scout A Thread reply",
      mentions: ["b1"],
      reply_to: "t1",
    });
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("A Thread reply"));
  });

  it("keeps each Thread's draft, attachment, mention and reply target isolated and restores them", async () => {
    const upload = vi.spyOn(api, "uploadFile").mockResolvedValue({
      id: "f-thread",
      chat: "g1",
      name: "brief.txt",
      media_type: "text/plain",
      size: 5,
      sha256: "0".repeat(64),
      author: { kind: "user", id: "u1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
    });
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const beta = groupMessage("b", "Beta", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const { view, space } = await mountGroupThreads({
      messages: [alpha, beta, alphaReply],
      setup: (s) => {
        s.groupThreads = [alpha, beta].map((root) => ({
          thread: {
            id: root.id,
            chat: "g1",
            author: root.author,
            preview: root.text,
            created: root.at,
            created_seq: root.seq,
            reply_count: 0,
            participants: [root.author],
            last_activity: root.at,
            last_activity_seq: root.seq,
          },
          status: "idle",
        }));
      },
    });
    openThreadFromStream(view.container, "a");
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Alpha reply"));
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a2"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a2");
    const alphaInput = threadComposerInput(view.container);
    flush(() => fireEvent.input(alphaInput, { target: { value: "Alpha draft @" } }));
    const listbox = await waitFor(() =>
      within(threadPane(view.container)).getByRole("listbox", { name: "Mention a member" }),
    );
    const mentionOption = within(listbox)
      .getAllByRole("option")
      .find((option) => !option.textContent?.includes("All Bots"));
    if (!mentionOption) throw new Error("no mention option");
    flush(() => fireEvent.click(mentionOption));
    const alphaDraft = alphaInput.value;
    expect(alphaDraft).toContain("@");
    fireEvent.change(
      threadPane(view.container).querySelector<HTMLInputElement>('input[type="file"]')!,
      {
        target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
      },
    );
    await waitFor(() =>
      expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy(),
    );
    expect(within(threadPane(view.container)).getByText(/Reply to Scout/)).toBeTruthy();

    openThreadFromStream(view.container, "b");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="b"]')).toBeTruthy(),
    );
    expect(threadPane(view.container).querySelector('article[data-message="a"]')).toBeNull();
    expect(threadComposerInput(view.container).value).toBe("");
    expect(within(threadPane(view.container)).queryByText(/Reply to/)).toBeNull();
    expect(within(threadPane(view.container)).queryByText("brief.txt")).toBeNull();
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "Beta reply" } }),
    );
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "Beta reply", reply_to: "b" });

    openThreadFromStream(view.container, "a");
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Alpha reply"));
    expect(threadComposerInput(view.container).value).toBe(alphaDraft);
    expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy();
    expect(within(threadPane(view.container)).getByText(/Reply to Scout/)).toBeTruthy();
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(2), { timeout: 3000 });
    expect(upload).toHaveBeenCalledWith(
      "g1",
      expect.any(File),
      "brief.txt",
      "text/plain",
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    const restoredSend = space.sent[1] as { mentions?: string[]; file?: string };
    expect(restoredSend).toMatchObject({ chat: "g1", reply_to: "a2" });
    expect(restoredSend.mentions?.length).toBeGreaterThan(0);
    expect(restoredSend.file).toBeTruthy();
  });

  it("clears a Thread's reply target when its send lands after the Thread closed", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const { view, space } = await mountGroupThreads({
      messages: [alpha, alphaReply],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "a",
              chat: "g1",
              author: alpha.author,
              preview: alpha.text,
              created: alpha.at,
              created_seq: alpha.seq,
              reply_count: 1,
              participants: [alpha.author, alphaReply.author],
              last_activity: alphaReply.at,
              last_activity_seq: alphaReply.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a2"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a2");
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "In flight" } }),
    );
    space.holdSends();
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await new Promise((resolve) => setTimeout(resolve, 0));

    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a2"]')).toBeTruthy(),
    );
    expect(threadComposerInput(view.container).value).toBe("");
    expect(within(threadPane(view.container)).queryByText(/Reply to/)).toBeNull();
  });

  it("restores a Thread's draft and attachment when its upload fails after the Thread closed", async () => {
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise((_, reject) => {
          rejectUpload = reject;
        }),
    );
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const { view } = await mountGroupThreads({
      messages: [alpha],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "a",
              chat: "g1",
              author: alpha.author,
              preview: alpha.text,
              created: alpha.at,
              created_seq: alpha.seq,
              reply_count: 0,
              participants: [alpha.author],
              last_activity: alpha.at,
              last_activity_seq: alpha.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "Draft to keep" } }),
    );
    fireEvent.change(
      threadPane(view.container).querySelector<HTMLInputElement>('input[type="file"]')!,
      {
        target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
      },
    );
    await waitFor(() =>
      expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy(),
    );
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(upload).toHaveBeenCalled());
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    rejectUpload?.(new Error("upload refused"));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    await new Promise((resolve) => setTimeout(resolve, 0));

    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a"]')).toBeTruthy(),
    );
    expect(threadComposerInput(view.container).value).toBe("Draft to keep");
    expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy();
  });

  it("keeps a reply target chosen while an earlier Thread send is still in flight", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const { view, space } = await mountGroupThreads({ messages: [alpha, alphaReply] });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a2"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a2");
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "In flight" } }),
    );
    space.holdSends();
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    replyInThread(view.container, "a");
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(within(threadPane(view.container)).getByText("Reply to Ada")).toBeTruthy();
  });

  it("lets a reopened Thread hear an earlier send's settled context", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const { view, space } = await mountGroupThreads({ messages: [alpha, alphaReply] });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a2"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a2");
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "In flight" } }),
    );
    space.holdSends();
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a2"]')).toBeTruthy(),
    );
    expect(within(threadPane(view.container)).getByText("Reply to Scout")).toBeTruthy();
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await waitFor(() =>
      expect(within(threadPane(view.container)).queryByText(/Reply to/)).toBeNull(),
    );
  });

  it("keeps a replacement Thread's new reply target when an older send settles", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const { view, space } = await mountGroupThreads({ messages: [alpha, alphaReply] });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a2"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a2");
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "In flight" } }),
    );
    space.holdSends();
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a");
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(within(threadPane(view.container)).getByText("Reply to Ada")).toBeTruthy();
  });

  it("restores a failed Thread File when a newer reply target is chosen during upload", async () => {
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise((_, reject) => {
          rejectUpload = reject;
        }),
    );
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const first: Message = {
      ...groupMessage("a2", "First reply", "bot", "b1"),
      thread_id: "a",
    };
    const second: Message = {
      ...groupMessage("a3", "Second reply", "user", "u3"),
      thread_id: "a",
    };
    const { view } = await mountGroupThreads({
      messages: [alpha, first, second],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "a",
              chat: "g1",
              author: alpha.author,
              preview: alpha.text,
              created: alpha.at,
              created_seq: alpha.seq,
              reply_count: 2,
              participants: [alpha.author, first.author, second.author],
              last_activity: second.at,
              last_activity_seq: second.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a3"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a2");
    expect(within(threadPane(view.container)).getByText("Reply to Scout")).toBeTruthy();
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "Failed draft" } }),
    );
    fireEvent.change(
      threadPane(view.container).querySelector<HTMLInputElement>('input[type="file"]')!,
      {
        target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
      },
    );
    await waitFor(() =>
      expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy(),
    );
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(upload).toHaveBeenCalled());
    replyInThread(view.container, "a3");
    expect(within(threadPane(view.container)).getByText("Reply to Linus")).toBeTruthy();
    rejectUpload?.(new Error("upload refused"));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    await waitFor(() => expect(threadComposerInput(view.container).value).toBe("Failed draft"));
    await waitFor(() =>
      expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy(),
    );
    expect(within(threadPane(view.container)).getByText("Reply to Linus")).toBeTruthy();
  });

  it("keeps a replacement Thread's newer reply while restoring an older failed File", async () => {
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise((_, reject) => {
          rejectUpload = reject;
        }),
    );
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const first: Message = {
      ...groupMessage("a2", "First reply", "bot", "b1"),
      thread_id: "a",
    };
    const second: Message = {
      ...groupMessage("a3", "Second reply", "user", "u3"),
      thread_id: "a",
    };
    const { view } = await mountGroupThreads({
      messages: [alpha, first, second],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "a",
              chat: "g1",
              author: alpha.author,
              preview: alpha.text,
              created: alpha.at,
              created_seq: alpha.seq,
              reply_count: 2,
              participants: [alpha.author, first.author, second.author],
              last_activity: second.at,
              last_activity_seq: second.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a3"]')).toBeTruthy(),
    );
    replyInThread(view.container, "a2");
    flush(() =>
      fireEvent.input(threadComposerInput(view.container), { target: { value: "Failed draft" } }),
    );
    fireEvent.change(
      threadPane(view.container).querySelector<HTMLInputElement>('input[type="file"]')!,
      {
        target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
      },
    );
    await waitFor(() =>
      expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy(),
    );
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() => expect(upload).toHaveBeenCalled());
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());

    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('article[data-message="a3"]')).toBeTruthy(),
    );
    expect(within(threadPane(view.container)).getByText("Reply to Scout")).toBeTruthy();
    replyInThread(view.container, "a3");
    expect(within(threadPane(view.container)).getByText("Reply to Linus")).toBeTruthy();
    rejectUpload?.(new Error("upload refused"));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    await waitFor(() => expect(threadComposerInput(view.container).value).toBe("Failed draft"));
    await waitFor(() =>
      expect(within(threadPane(view.container)).getByText("brief.txt")).toBeTruthy(),
    );
    expect(within(threadPane(view.container)).getByText("Reply to Linus")).toBeTruthy();
  });

  it("renders Thread Messages with the Chat's Files, Pages, Apps, Cards, and identity", async () => {
    const file = fileOf({ id: "f-thread", chat: "g1", name: "brief.txt", size: 5 });
    const page = pageOf({ id: "pg-thread", chat: "g1", title: "Thread report" });
    const root = groupMessage("t1", "Rich Thread", "user", "u1");
    root.runs = ["r-thread"];
    const fileReply: Message = {
      ...groupMessage("r-file", "The file", "bot", "b1"),
      thread_id: "t1",
      file: file.id,
    };
    const pageReply: Message = {
      ...groupMessage("r-page", "The Page", "bot", "b2"),
      thread_id: "t1",
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const appReply: Message = {
      ...groupMessage("r-app", "The App", "bot", "b1"),
      thread_id: "t1",
      card: appCard,
    };
    const questionReply: Message = {
      ...groupMessage("r-question", "Choose one", "bot", "b2"),
      thread_id: "t1",
      run: "r-thread",
      card: { kind: "question", question: "q-thread", input: { text: "Choose one" } },
    };
    const handoffReply: Message = {
      ...groupMessage("r-handoff", "Next Bot", "bot", "b1"),
      thread_id: "t1",
      handoff: { root: "t1", hop: 1, path: ["b1", "b2"], command: "command-thread" },
    };

    const { view } = await mountGroupThreads({
      messages: [root, fileReply, pageReply, appReply, questionReply, handoffReply],
      setup: (s, fake) => {
        fake.serveFiles();
        s.fileContents[appFile.id] = appHtml;
        s.files = [file, appFile];
        s.pages = [page];
        s.questions = [
          {
            question: "q-thread",
            answer: null,
            message: "r-question",
            run: "r-thread",
            chat: "g1",
            bot: "b2",
            acting: "u1",
            step: 1,
            index: 0,
            call: "call-thread",
            input: { text: "Choose one" },
            decision: null,
            expired: false,
            expires_at: null,
            closed: false,
            seq: "1",
          },
        ];
        s.groupApprovals = [
          {
            approval: "a-thread",
            run: "r-thread",
            bot: "b1",
            chat: "g1",
            action: "act-thread",
            step: 1,
            tool: "shell",
            summary: "printf thread",
            reason: "rule",
            rule: null,
          },
        ];
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 5,
              participants: [root.author, { kind: "bot", id: "b1" }, { kind: "bot", id: "b2" }],
              last_activity: handoffReply.at,
              last_activity_seq: handoffReply.seq,
            },
            status: "waiting",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(threadPane(view.container).querySelector("iframe")).toBeTruthy());
    await waitFor(() =>
      expect(
        threadPane(view.container).querySelector(`button[data-page="${page.id}"]`),
      ).toBeTruthy(),
    );
    const pane = threadPane(view.container);
    expect(pane.querySelector(`button[data-page="${page.id}"]`)?.textContent).toContain(
      "Thread report",
    );
    expect(pane.querySelector("[data-avatar-engine]")).toBeTruthy();
    expect(pane.textContent).toContain("brief.txt");
    expect(pane.querySelector('[data-approval="a-thread"]')).toBeTruthy();
    expect(within(pane).getByText("Choose one")).toBeTruthy();
    expect(pane.textContent).toContain("Scout to Quill");
  });

  it("pushes ThreadView on a phone and Back returns to Threads once", async () => {
    history.replaceState({ chat: "g1" }, "");
    const root = groupMessage("t1", "Phone Thread", "user", "u1");
    const { view } = await mountGroupThreads({
      messages: [root],
      mobile: true,
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    const sheet = await openThreadsView(view.container);
    flush(() =>
      fireEvent.click(sheet.querySelector<HTMLButtonElement>('button[data-thread-id="t1"]')!),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(history.state?.nehaOverlay).toEqual({ kind: "thread", thread: "t1" });

    history.back();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy();
    expect(history.state?.chat).toBe("g1");
  });

  it("shows Thread read, failed-send, and unknown-send errors on a phone", async () => {
    history.replaceState({ chat: "g1" }, "");
    const root = groupMessage("t1", "Error Thread", "user", "u1");
    const { view, space } = await mountGroupThreads({
      messages: [root],
      mobile: true,
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    space.refuse.conversation_read = new Error("Thread read refused");
    openThreadFromStream(view.container, "t1");
    await waitFor(() =>
      expect(
        within(threadPane(view.container)).getByRole("button", { name: "Try again" }),
      ).toBeTruthy(),
    );
    delete space.refuse.conversation_read;
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Try again" }),
      ),
    );
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Error Thread"));

    space.refuse.message_send = new Error("Send refused");
    const input = threadComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "Never sent" } }));
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('[role="alert"]')?.textContent).toContain(
        "The Message did not reach the Space.",
      ),
    );
    expect(input.value).toBe("Never sent");

    delete space.refuse.message_send;
    space.loseSendAnswer(new ProtocolError("timeout", "The Space did not answer in time.", false));
    fireEvent.submit(threadComposerForm(view.container));
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('[role="alert"]')?.textContent).toContain(
        "Delivery is unknown; the Space may already have it.",
      ),
    );
    expect(input.value).toBe("");
    expect(space.sent).toEqual([{ chat: "g1", text: "Never sent", reply_to: "t1" }]);
  });

  it("classifies a run-only live Bot reply and refreshes a Thread read in flight", async () => {
    const root = groupMessage("t1", "Live Thread", "user", "u1");
    root.runs = ["r-live"];
    let release: () => void = () => undefined;
    let reading = false;
    const { view, space, emit } = await mountGroupThreads({
      messages: [root],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
        s.threadReadDelay = () => {
          reading = true;
          s.threadReadDelay = null;
          return new Promise<void>((resolve) => {
            release = resolve;
          });
        };
      },
    });
    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(reading).toBe(true));
    space.groupMessages.push({
      ...groupMessage("r-live", "Live Bot reply", "bot", "b1"),
      thread_id: "t1",
      run: "r-live",
    });
    emit(
      "neha.message.added",
      {
        chat: "g1",
        message: "r-live",
        text: "Live Bot reply",
        file: null,
        run: "r-live",
        runs: [],
        mentions: [],
        all_bots: false,
      },
      { kind: "bot", id: "b1" },
    );
    expect(
      view.container.querySelector('#group-stream-panel article[data-message="r-live"]'),
    ).toBeNull();
    release();
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Live Bot reply"));
  });

  it("shows a sole Thread's audience Approval and lets a Post member skip its Question", async () => {
    const root = groupMessage("t1", "Request Thread", "user", "u1");
    const questionMessage: Message = {
      ...groupMessage("r-question", "Choose a direction", "bot", "b1"),
      thread_id: "t1",
      card: { kind: "question", question: "q-other", input: { text: "Choose a direction" } },
    };
    const { view, space } = await mountGroupThreads({
      messages: [root, questionMessage],
      setup: (s) => {
        s.questions = [
          {
            question: "q-other",
            answer: null,
            message: "r-question",
            run: "r-question",
            chat: "g1",
            bot: "b1",
            acting: "u2",
            step: 1,
            index: 0,
            call: "call-other",
            input: { text: "Choose a direction" },
            decision: null,
            expired: false,
            expires_at: null,
            closed: false,
            seq: "1",
          },
        ];
        s.groupApprovals = [
          {
            approval: "a-audience",
            conversation: "g1",
            bot: "b1",
            tool: "shell",
            summary: "printf approved",
            cautions: [],
            waiting_on: "u2",
            decided: null,
            can_answer: true,
          },
        ];
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 1,
              participants: [root.author, questionMessage.author],
              last_activity: questionMessage.at,
              last_activity_seq: questionMessage.seq,
            },
            status: "waiting",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    const pane = threadPane(view.container);
    await waitFor(() => expect(within(pane).getByRole("button", { name: "Skip" })).toBeTruthy());
    const approvalCard = pane.querySelector<HTMLElement>('[data-approval="a-audience"]')!;
    expect(approvalCard.textContent).toContain("Waiting for Grace");
    expect(approvalCard.textContent).toContain("printf approved");

    flush(() => fireEvent.click(within(approvalCard).getByRole("button", { name: "Allow once" })));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a-audience", allow: true, lasting: false });

    flush(() => fireEvent.click(within(pane).getByRole("button", { name: "Skip" })));
    expect(space.questionDecisions).toHaveLength(0);
    flush(() => fireEvent.click(within(pane).getByRole("button", { name: "Skip question" })));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "q-other",
      decision: { kind: "skipped" },
    });
  });

  it("places a multi-Thread audience Approval by its explicit Thread context", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const beta = groupMessage("b", "Beta", "user", "u1");
    const { view } = await mountGroupThreads({
      messages: [alpha, beta],
      setup: (s) => {
        s.groupThreads = [alpha, beta].map((root) => ({
          thread: {
            id: root.id,
            chat: "g1",
            author: root.author,
            preview: root.text,
            created: root.at,
            created_seq: root.seq,
            reply_count: 0,
            participants: [root.author],
            last_activity: root.at,
            last_activity_seq: root.seq,
          },
          status: "idle" as const,
        }));
        s.groupApprovals = [
          {
            approval: "a-explicit",
            conversation: "g1",
            bot: "b1",
            tool: "shell",
            summary: "printf explicit",
            cautions: [],
            waiting_on: "u2",
            decided: null,
            can_answer: true,
            thread: "a",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "a");
    await waitFor(() =>
      expect(threadPane(view.container).querySelector('[data-approval="a-explicit"]')).toBeTruthy(),
    );
    expect(threadPane(view.container).textContent).toContain("printf explicit");
    expect(
      within(threadPane(view.container)).getByRole("button", { name: "Allow once" }),
    ).toBeTruthy();

    openThreadFromStream(view.container, "b");
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Beta"));
    expect(threadPane(view.container).querySelector('[data-approval="a-explicit"]')).toBeNull();
  });

  it("shows and answers an Acting User's Subagent Approval inside its Thread", async () => {
    const root = groupMessage("t-sub", "Subagent Thread", "user", "u1");
    const { view, space } = await mountGroupThreads({
      messages: [root],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t-sub",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "waiting",
            background: [
              { subagent: "s-sub", title: "Research", status: "waiting", run: "run-sub" },
            ],
          },
        ];
        s.groupApprovals = [
          {
            approval: "a-sub",
            run: "run-sub",
            bot: "b1",
            chat: "g1",
            action: "act-sub",
            step: 1,
            tool: "shell",
            summary: "shell: ls",
            reason: "first_use_local",
            cautions: [],
            acting: "u1",
            decided: null,
            subagent_title: "Research",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t-sub");
    const card = await waitFor(() => {
      const found = threadPane(view.container).querySelector<HTMLElement>(
        '[data-approval="a-sub"]',
      );
      if (!found) throw new Error("no subagent approval card");
      return found;
    });
    expect(card.textContent).toContain("For: Research");
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Allow once" })));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a-sub", allow: true, lasting: false });
  });

  it("names a live Subagent audience Approval without raising the viewer's own Waiting badge", async () => {
    const root = groupMessage("t-audience", "Audience Thread", "user", "u1");
    const { view, space, runtime } = await mountGroupThreads({
      messages: [root],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t-audience",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t-audience");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(threadPane(view.container).querySelector("[data-approval]")).toBeNull();

    const audience: ApprovalAudienceView = {
      approval: "a-audience-sub",
      conversation: "g1",
      thread: "t-audience",
      bot: "b1",
      tool: "shell",
      cautions: [],
      waiting_on: "u2",
      decided: null,
      can_answer: true,
      subagent_title: "Research",
    };
    space.groupApprovals = [audience];
    space.groups[0]!.status = "working";
    space.handlers?.onEvent?.({
      seq: "70",
      kind: "neha.approval.requested",
      version: 1,
      at: "2026-01-01T00:01:10.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u2",
      data: { ...audience, action: "act-audience" },
    });
    const card = await waitFor(() => {
      const found = threadPane(view.container).querySelector<HTMLElement>(
        '[data-approval="a-audience-sub"]',
      );
      if (!found) throw new Error("no live subagent audience approval");
      return found;
    });
    expect(card.textContent).toContain("For: Research");
    expect(card.textContent).toContain("Waiting for Grace to approve — you can also respond");
    expect(within(card).getByRole("button", { name: "Allow once" })).toBeTruthy();
    expect(
      runtime
        .attentionEntries()
        .some((entry) => entry.kind === "approval" && entry.waitingOn === "u1"),
    ).toBe(false);
  });

  it("refreshes an open Thread's background as its Subagent starts", async () => {
    const root = groupMessage("t-live", "Live Thread", "user", "u1");
    const { view, space, emit } = await mountGroupThreads({
      messages: [root],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t-live",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t-live");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(within(threadPane(view.container)).queryByText(/Research/)).toBeNull();

    const subagent = {
      subagent: "s-live",
      title: "Research",
      status: "running" as const,
      run: "run-live",
      can_stop: true,
    };
    space.groupThreads = [{ ...space.groupThreads[0]!, status: "working", background: [subagent] }];
    space.groups[0]!.background = [subagent];
    emit("neha.run.queued", {
      run: "run-live",
      chat: "g1",
      bot: "b1",
      command: "run-live",
      message: root.id,
      origin: "subagent",
      subagent: "s-live",
      subagent_title: "Research",
      subagent_parent: "parent-live",
      input: "Check the list",
    });
    await waitFor(() => {
      const row = threadPane(view.container).querySelector<HTMLElement>('[data-jobline="work"]');
      expect(row?.textContent).toContain("Working…");
      expect(row?.querySelector("button")).toBeTruthy();
    });
    expect(threadPane(view.container).textContent).not.toContain("Research");
  });

  it("hides the Thread composer for a Read-only Group and shows it for a writer", async () => {
    const readOnly: Group = {
      ...groupFixture(),
      owner: "u3",
      members: [
        { member: { kind: "user", id: "u3" }, role: "manage" },
        { member: { kind: "user", id: "u1" }, role: "read" },
      ],
    };
    const root = groupMessage("t-read", "Read-only Thread", "user", "u1");
    const readSlice = await mountGroupThreads({
      group: readOnly,
      messages: [root],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t-read",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(readSlice.view.container, "t-read");
    await waitFor(() =>
      expect(readSlice.view.container.querySelector("#thread-pane")).toBeTruthy(),
    );
    expect(within(threadPane(readSlice.view.container)).queryByRole("combobox")).toBeNull();
    expect(
      within(threadPane(readSlice.view.container)).queryByRole<HTMLButtonElement>("button", {
        name: "Attach a file",
      }),
    ).toBeNull();
    flush(() =>
      fireEvent.click(
        within(threadPane(readSlice.view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(readSlice.view.container.querySelector("#thread-pane")).toBeNull());
    await openThreadsView(readSlice.view.container);
    const threadsInput = screen.getByRole<HTMLTextAreaElement>("combobox", {
      name: "Start a new Thread…",
    });
    expect(threadsInput.disabled).toBe(true);
    expect(screen.getByRole<HTMLButtonElement>("button", { name: "Attach a file" }).disabled).toBe(
      true,
    );
    expect(screen.queryByRole("button", { name: "Mention a Member or Bot" })).toBeNull();
    expect(threadsInput.getAttribute("placeholder")).toBe("Start a new Thread…");

    readSlice.view.unmount();
    const writeSlice = await mountGroupThreads();
    await openThreadsView(writeSlice.view.container);
    expect(
      screen.getByRole<HTMLTextAreaElement>("combobox", { name: "Start a new Thread…" }).disabled,
    ).toBe(false);
  });

  it("keeps Group and Thread drafts separate and preserves the editor across the panel layout", async () => {
    const root = groupMessage("t1", "Draft Thread", "user", "u1");
    const { view } = await mountGroupThreads({
      messages: [root],
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 1,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    const groupInput = screen.getByRole<HTMLTextAreaElement>("combobox");
    const groupForm = () => groupInput.closest("form")!;
    expect(groupForm().classList.contains("composer--group")).toBe(true);
    expect(groupForm().classList.contains("composer--composed")).toBe(false);
    flush(() => fireEvent.input(groupInput, { target: { value: "Group half" } }));
    expect(groupForm().classList.contains("composer--composed")).toBe(true);

    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    const threadInput = threadComposerInput(view.container);
    const threadForm = () => threadInput.closest("form")!;
    expect(threadForm().classList.contains("composer--group")).toBe(false);
    expect(threadForm().classList.contains("composer--composed")).toBe(false);
    expect(groupInput.value).toBe("Group half");
    expect(document.activeElement).not.toBe(threadInput);
    expect(view.container.querySelector("#group-composer-stub")).toBeTruthy();

    flush(() => fireEvent.input(threadInput, { target: { value: "Thread reply" } }));
    const expandButton = within(threadPane(view.container)).getByRole<HTMLButtonElement>("button", {
      name: "Expand Thread",
    });
    flush(() => fireEvent.click(expandButton));
    const chatSection = screen.getByRole("region", { name: "Group Launch" });
    await waitFor(() => expect(chatSection.classList.contains("chat--thread-wide")).toBe(true));
    expect(
      within(threadPane(view.container)).getByRole("button", {
        name: "Show this Thread beside the Group",
      }),
    ).toBeTruthy();
    expect(threadComposerInput(view.container)).toBe(threadInput);
    expect(threadInput.value).toBe("Thread reply");

    const besideButtons = screen.getAllByRole("button", {
      name: "Show this Thread beside the Group",
    });
    expect(besideButtons).toHaveLength(2);
    const peek = besideButtons.find((button) => !threadPane(view.container).contains(button));
    if (!peek) throw new Error("no Thread peek control");
    flush(() => fireEvent.click(peek));
    await waitFor(() => expect(chatSection.classList.contains("chat--thread-wide")).toBe(false));

    flush(() =>
      fireEvent.click(
        view.container.querySelector<HTMLButtonElement>("#group-composer-stub button")!,
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(screen.getByRole<HTMLTextAreaElement>("combobox").value).toBe("Group half");
    expect(groupForm().classList.contains("composer--composed")).toBe(true);

    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(threadComposerInput(view.container).value).toBe("Thread reply"));
  });

  it("expands a mobile Thread composer to the multiline sheet for a multi-line draft", async () => {
    const root = groupMessage("t1", "Draft Thread", "user", "u1");
    const { view } = await mountGroupThreads({
      messages: [root],
      mobile: true,
      setup: (s) => {
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    const input = threadComposerInput(view.container);
    const form = () => threadComposerForm(view.container);
    expect(form().classList.contains("composer--group")).toBe(false);
    expect(form().classList.contains("composer--multiline")).toBe(false);

    flush(() => fireEvent.input(input, { target: { value: "One line" } }));
    await waitFor(() => expect(form().classList.contains("composer--multiline")).toBe(false));

    flush(() => fireEvent.input(input, { target: { value: "First line\nSecond line" } }));
    await waitFor(() => expect(form().classList.contains("composer--multiline")).toBe(true));
    expect(form().classList.contains("composer--composed")).toBe(false);

    flush(() => fireEvent.input(input, { target: { value: "" } }));
    await waitFor(() => expect(form().classList.contains("composer--multiline")).toBe(false));
  });

  it("keeps a Question draft across closing and reopening its Thread", async () => {
    const root = groupMessage("t1", "Question Thread", "user", "u1");
    const questionMessage: Message = {
      ...groupMessage("r-question", "Pick a time", "bot", "b1"),
      thread_id: "t1",
      card: {
        kind: "question",
        question: "q-draft",
        input: { text: "Pick a time", options: ["Morning", "Evening"] },
      },
    };
    const { view } = await mountGroupThreads({
      messages: [root, questionMessage],
      setup: (s) => {
        s.questions = [
          {
            question: "q-draft",
            answer: null,
            message: "r-question",
            run: "r-question",
            chat: "g1",
            bot: "b1",
            acting: "u1",
            step: 1,
            index: 0,
            call: "ask-draft",
            input: { text: "Pick a time", options: ["Morning", "Evening"] },
            decision: null,
            expired: false,
            expires_at: null,
            closed: false,
            seq: "2",
          },
        ];
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 1,
              participants: [root.author, questionMessage.author],
              last_activity: questionMessage.at,
              last_activity_seq: questionMessage.seq,
            },
            status: "waiting",
          },
        ];
      },
    });
    openThreadFromStream(view.container, "t1");
    const morning = await waitFor(() =>
      within(threadPane(view.container)).getByRole<HTMLButtonElement>("button", {
        name: "Morning",
      }),
    );
    flush(() => fireEvent.click(morning));
    const questionText = threadPane(view.container).querySelector<HTMLTextAreaElement>(
      "section textarea",
    )!;
    flush(() => fireEvent.input(questionText, { target: { value: "After lunch" } }));
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
      ),
    );
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());

    openThreadFromStream(view.container, "t1");
    const reopenedMorning = await waitFor(() =>
      within(threadPane(view.container)).getByRole<HTMLButtonElement>("button", {
        name: "Morning",
      }),
    );
    expect(reopenedMorning.getAttribute("aria-pressed")).toBe("true");
    expect(
      threadPane(view.container).querySelector<HTMLTextAreaElement>("section textarea")?.value,
    ).toBe("After lunch");
  });

  it("reconciles every missing overlay history step when the workspace becomes compact", async () => {
    history.replaceState({ chat: "g1" }, "");
    const page = pageOf({ id: "pg-compact", chat: "g1", title: "Compact report" });
    const root: Message = {
      ...groupMessage("t1", "Compact Page Thread", "user", "u1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    type RectObserver = { target?: Element; callback: ResizeObserverCallback };
    const observers: RectObserver[] = [];
    class FakeResizeObserver {
      private readonly entry: RectObserver;
      constructor(callback: ResizeObserverCallback) {
        this.entry = { callback };
        observers.push(this.entry);
      }
      observe(target: Element) {
        this.entry.target = target;
      }
      disconnect() {}
      unobserve() {}
    }
    const resize = (observer: RectObserver, width: number) =>
      observer.callback([{ contentRect: { width } } as ResizeObserverEntry], {} as ResizeObserver);
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);

    const { view, setIsMobile, viewport } = await mountGroupThreads({
      messages: [root],
      setup: (s, fake) => {
        fake.serveFiles();
        s.pages = [page];
        s.pageContents[page.id] = "<!doctype html><html><body>Report</body></html>";
        s.groupThreads = [
          {
            thread: {
              id: "t1",
              chat: "g1",
              author: root.author,
              preview: root.text,
              created: root.at,
              created_seq: root.seq,
              reply_count: 0,
              participants: [root.author],
              last_activity: root.at,
              last_activity_seq: root.seq,
            },
            status: "idle",
          },
        ];
      },
    });
    // The stream's own ResizeObserver also watches the conversation pane,
    // which contains the header; pick the Chat section's width observer.
    const chatObserver = observers.find(
      (observer) =>
        observer.target?.tagName === "SECTION" &&
        observer.target?.querySelector('[aria-label="Open members of Launch"]'),
    );
    if (!chatObserver) throw new Error("no Chat resize observer");
    flush(() => resize(chatObserver, 1000));
    flush(() => {
      viewport.setWidth(390);
      setIsMobile(true);
    });
    openThreadFromStream(view.container, "t1");
    await waitFor(() =>
      expect(
        threadPane(view.container).querySelector(`button[data-page="${page.id}"]`),
      ).toBeTruthy(),
    );
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: "t1" });

    // Widen the workspace, then open a reader over the Thread.
    flush(() => {
      viewport.setWidth(1440);
      setIsMobile(false);
      resize(chatObserver, 1000);
    });
    flush(() =>
      fireEvent.click(
        threadPane(view.container).querySelector<HTMLButtonElement>(
          `button[data-page="${page.id}"]`,
        )!,
      ),
    );
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeTruthy(),
    );
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: "t1" });

    // Narrowing the workspace again gives the reader the missing step.
    flush(() => resize(chatObserver, 500));
    await waitFor(() =>
      expect(history.state?.nehaOverlay).toMatchObject({
        kind: "page",
        page: page.id,
        thread: "t1",
      }),
    );
    history.back();
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeNull(),
    );
    expect(view.container.querySelector("#thread-pane")).toBeTruthy();
    history.back();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(screen.getByRole("button", { name: "Open members of Launch" })).toBeTruthy();
  });

  it("keeps an in-flight Thread upload alive across Thread close/reopen but aborts it when leaving the Group", async () => {
    let capturedSignal: AbortSignal | undefined;
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    vi.spyOn(api, "uploadFile").mockImplementation(
      (_chat, _file, _name, _type, options) =>
        new Promise<FileSummary>((_resolve, reject) => {
          capturedSignal = options?.signal;
          rejectUpload = reject;
          options?.signal?.addEventListener("abort", () => {
            reject(new DOMException("Aborted", "AbortError"));
          });
        }),
    );

    const { view, space, runtime } = await mountGroupThreads({
      messages: [groupMessage("gm-root", "Start thread", "user", "u3")],
    });
    openThreadFromStream(view.container, "gm-root");
    const pane = await waitFor(() => screen.getByRole("region", { name: "Start thread" }));

    const picked = new File(["thread-payload"], "clip.txt", { type: "text/plain" });
    const fileInput = pane.querySelector<HTMLInputElement>('input[type="file"]');
    if (!fileInput) throw new Error("no Thread file input");
    flush(() => fireEvent.change(fileInput, { target: { files: [picked] } }));
    await waitFor(() => expect(within(pane).getByText("clip.txt")).toBeTruthy());
    fireEvent.submit(pane.querySelector<HTMLFormElement>("form")!);
    await waitFor(() => expect(capturedSignal).toBeDefined());
    expect(capturedSignal?.aborted).toBe(false);

    flush(() => fireEvent.click(within(pane).getByRole("button", { name: "Close Thread" })));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Start thread" })).toBeNull());
    expect(capturedSignal?.aborted).toBe(false);

    openThreadFromStream(view.container, "gm-root");
    await waitFor(() => expect(screen.getByRole("region", { name: "Start thread" })).toBeTruthy());
    expect(capturedSignal?.aborted).toBe(false);

    // Switching away from the Group aborts the in-flight Thread upload.
    await runtime.selectChat(space.chat);
    await waitFor(() => expect(capturedSignal?.aborted).toBe(true));
    rejectUpload?.();
  });

  it("reopens a cached Thread at once and merges its silent refresh in place", async () => {
    const root = groupMessage("t1", "Topic one", "user", "u1");
    const reply: Message = {
      ...groupMessage("r1", "Reply one", "bot", "b1"),
      thread_id: "t1",
    };
    const second = groupMessage("t2", "Topic two", "user", "u1");
    const { view, space } = await mountGroupThreads({
      messages: [root, reply, second],
      setup: (s) => {
        s.groupThreads = [threadSummaryOf(root), threadSummaryOf(second)];
      },
    });
    await openThreadsView(view.container);
    const threadRow = (id: string) => {
      const row = view.container.querySelector<HTMLButtonElement>(`button[data-thread-id="${id}"]`);
      if (!row) throw new Error(`no Thread row ${id}`);
      return row;
    };
    const closeThread = () => {
      flush(() =>
        fireEvent.click(
          within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
        ),
      );
    };

    flush(() => fireEvent.click(threadRow("t1")));
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Reply one"));
    closeThread();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    flush(() => fireEvent.click(threadRow("t2")));
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Topic two"));
    closeThread();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());

    const release = space.holdCommand("conversation_read");
    try {
      flush(() => fireEvent.click(threadRow("t1")));
      const pane = threadPane(view.container);
      expect(pane.textContent).toContain("Reply one");
      expect(within(pane).queryByText("Loading…")).toBeNull();
      const row = pane.querySelector<HTMLElement>('article[data-message="r1"]');
      if (!row) throw new Error("no cached reply row");

      space.groupMessages.push({
        ...groupMessage("r2", "Fresh reply", "bot", "b1"),
        thread_id: "t1",
      });
      release();
      await waitFor(() => expect(threadPane(view.container).textContent).toContain("Fresh reply"));
      expect(threadPane(view.container).querySelector('article[data-message="r1"]')).toBe(row);
      expect(within(threadPane(view.container)).queryByText("Loading…")).toBeNull();
    } finally {
      release();
    }

    const releaseSwitch = space.holdCommand("conversation_read");
    try {
      flush(() => fireEvent.click(threadRow("t2")));
      expect(threadPane(view.container).textContent).toContain("Topic two");
      expect(within(threadPane(view.container)).queryByText("Loading…")).toBeNull();
      releaseSwitch();
      await drain();
    } finally {
      releaseSwitch();
    }
  });

  it("shows cached Threads and the Board tab at once when returning to a Group", async () => {
    const first = { ...groupFixture(), id: "g1", name: "Launch" };
    const second = { ...groupFixture(), id: "g2", name: "Second" };
    const topic = groupMessage("t1", "Topic one", "user", "u1");
    const taskRoot = groupMessage("m1", "Ship the launch", "user", "u1");
    const other: Message = {
      ...groupMessage("x1", "Other topic", "user", "u1"),
      chat: "g2",
    };
    const { view, runtime, space } = await mountGroupThreads({
      group: first,
      groups: [first, second],
      messages: [topic, taskRoot, other],
      setup: (s) => {
        s.groupThreads = [
          threadSummaryOf(topic),
          threadSummaryOf(taskRoot),
          threadSummaryOf(other),
        ];
        s.tasks = [groupTaskFixture("m1")];
      },
    });
    await waitFor(() => {
      const cached = runtime.threadCache.getGroup("g1");
      expect(cached?.summariesLoaded).toBe(true);
      expect(cached?.tasksLoaded).toBe(true);
    });

    const directory = await openThreadsView(view.container);
    await waitFor(() => expect(directory.textContent).toContain("Topic one"));
    const boardControl = groupViewControl(view.container, "board");
    if (!boardControl) throw new Error("no Board view control");
    flush(() => fireEvent.click(boardControl));
    await waitFor(() =>
      expect(view.container.querySelector("#group-board-panel")?.textContent).toContain(
        "Ship the launch",
      ),
    );

    await runtime.selectGroup(second);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Second" })).toBeTruthy(),
    );
    await waitFor(() => expect(runtime.threadCache.getGroup("g2")?.summariesLoaded).toBe(true));

    const releaseThreads = space.holdCommand("group_threads_list");
    const releaseTasks = space.holdCommand("task_list");
    try {
      await runtime.selectGroup(first);
      await waitFor(() =>
        expect(screen.getByRole("button", { name: "Open members of Launch" })).toBeTruthy(),
      );
      flush();
      const boardPanel = view.container.querySelector<HTMLElement>("#group-board-panel");
      expect(boardPanel).toBeTruthy();
      expect(boardPanel?.textContent).toContain("Ship the launch");
      expect(within(boardPanel!).queryByText("Loading…")).toBeNull();

      const threadsControl = groupViewControl(view.container, "threads");
      if (!threadsControl) throw new Error("no Threads view control");
      flush(() => fireEvent.click(threadsControl));
      const cachedDirectory = await waitFor(() => {
        const found = view.container.querySelector<HTMLElement>('[aria-label="Threads of Launch"]');
        if (!found) throw new Error("no Threads directory");
        return found;
      });
      expect(cachedDirectory.textContent).toContain("Topic one");
      expect(cachedDirectory.textContent).not.toContain("Other topic");
      expect(within(cachedDirectory).queryByText("Loading…")).toBeNull();
    } finally {
      releaseThreads();
      releaseTasks();
    }
  });

  it("keeps the newest Thread when reads answer out of order and drops a late read after Group deletion", async () => {
    const alpha = groupMessage("a", "Alpha topic", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const beta = groupMessage("b", "Beta topic", "user", "u1");
    const betaReply: Message = {
      ...groupMessage("b2", "Beta reply", "bot", "b1"),
      thread_id: "b",
    };
    const { view, space, runtime, emit } = await mountGroupThreads({
      messages: [alpha, alphaReply, beta, betaReply],
      setup: (s) => {
        s.groupThreads = [threadSummaryOf(alpha), threadSummaryOf(beta)];
      },
    });
    const releaseAlpha = space.holdCommand("conversation_read");
    const releaseBeta = space.holdCommand("conversation_read");
    try {
      openThreadFromStream(view.container, "a");
      flush();
      openThreadFromStream(view.container, "b");
      flush();
      releaseBeta();
      await waitFor(() => expect(threadPane(view.container).textContent).toContain("Beta reply"));
      releaseAlpha();
      await drain();
      expect(threadPane(view.container).textContent).toContain("Beta reply");
      expect(threadPane(view.container).textContent).not.toContain("Alpha reply");
      expect(runtime.threadCache.getThread("g1", "b")?.messages.map((entry) => entry.id)).toEqual([
        "b",
        "b2",
      ]);
      expect(runtime.threadCache.getThread("g1", "a")).toBeUndefined();
    } finally {
      releaseAlpha();
      releaseBeta();
    }

    const releaseLate = space.holdCommand("conversation_read");
    try {
      openThreadFromStream(view.container, "a");
      await waitFor(() =>
        expect(
          space.frames.filter((frame) => frame.name === "conversation_read").length,
        ).toBeGreaterThan(0),
      );
      emit("neha.group.deleted", { group: "g1", members: ["u1"] });
      flush();
      releaseLate();
      await drain();
      expect(runtime.threadCache.getThread("g1", "a")).toBeUndefined();
      expect(runtime.threadCache.getGroup("g1")).toBeUndefined();
    } finally {
      releaseLate();
    }
  });

  it("keeps cached Thread Messages on refresh failure and evicts them on access loss", async () => {
    const root = groupMessage("t1", "Cached topic", "user", "u1");
    const reply: Message = {
      ...groupMessage("r1", "Cached reply", "bot", "b1"),
      thread_id: "t1",
    };
    const { view, space, runtime } = await mountGroupThreads({
      messages: [root, reply],
      setup: (s) => {
        s.groupThreads = [threadSummaryOf(root, { reply_count: 1 })];
      },
    });
    const closeThread = () =>
      flush(() =>
        fireEvent.click(
          within(threadPane(view.container)).getByRole("button", { name: "Close Thread" }),
        ),
      );

    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Cached reply"));
    await waitFor(() => expect(runtime.threadCache.getThread("g1", "t1")).toBeDefined());
    closeThread();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());

    space.refuse.conversation_read = new Error("Thread read refused");
    openThreadFromStream(view.container, "t1");
    await waitFor(() => expect(threadPane(view.container).textContent).toContain("Cached reply"));
    expect(within(threadPane(view.container)).queryByText("Loading…")).toBeNull();
    await waitFor(() => expect(within(threadPane(view.container)).getByRole("alert")).toBeTruthy());
    expect(runtime.threadCache.getThread("g1", "t1")).toBeDefined();
    delete space.refuse.conversation_read;
    flush(() =>
      fireEvent.click(
        within(threadPane(view.container)).getByRole("button", { name: "Try again" }),
      ),
    );
    await waitFor(() => expect(within(threadPane(view.container)).queryByRole("alert")).toBeNull());
    expect(threadPane(view.container).textContent).toContain("Cached reply");

    closeThread();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    space.refuse.conversation_read = new ProtocolError("not_found", "gone");
    openThreadFromStream(view.container, "t1");
    expect(threadPane(view.container).textContent).toContain("Cached reply");
    await waitFor(() => expect(runtime.threadCache.getThread("g1", "t1")).toBeUndefined());
    await waitFor(() =>
      expect(
        within(threadPane(view.container)).getByRole("button", { name: "Try again" }),
      ).toBeTruthy(),
    );
    expect(threadPane(view.container).textContent).not.toContain("Cached reply");
    delete space.refuse.conversation_read;
  });
});
