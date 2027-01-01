// Slice tests for Group stream messaging, mentions, file attachments, handoffs,
// deleted-Bot markers, Page Card / Page Viewer invalidation, silent runs, and
// Group composer placeholders — mounted directly on `ChatPage` + `createFakeSpace()`.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Author,
  Commands,
  Computer,
  FileSummary,
  Group,
  Message,
  Model,
  Provider,
  RecordEvent,
} from "@/shared/api";
import { api } from "@/shared/http";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { createFakeSpace, type FakeSpace, fileOf, pageOf } from "@/test/fakeSpace";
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

async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

interface WorkspaceSliceOptions {
  group?: Group;
  messages?: Message[];
  setup?: (space: FakeSpace) => void;
}

async function mountGroupWorkspace(options: WorkspaceSliceOptions = {}) {
  const fake = createFakeSpace();
  const { space } = fake;
  const primaryGroup = options.group ?? groupFixture();
  space.extraBots = [
    space.otherBot,
    ...space.extraBots.filter((bot) => bot.id !== space.otherBot.id),
  ];
  space.groups = [primaryGroup];
  space.groupMessages = options.messages ?? [];
  options.setup?.(space);

  const viewport = stubMatchMedia({ width: 1024, theme: "light" });
  const commands = fake.createCommands() as unknown as Commands;
  const [account] = createSignal<Account>(space.account as Account);
  const [providers, setProviders] = createSignal<Provider[]>(space.providers);
  const [models, setModels] = createSignal<Model[]>(space.models);
  const [workspace, setWorkspace] = createSignal<"opening" | "ready" | "failed">("ready");
  const [readFailed, setReadFailed] = createSignal(false);
  const [errorText, setErrorText] = createSignal<string | null>(null);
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
      isMobile: () => false,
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
        isMobile: () => false,
        isWide: () => true,
      },
      pane: {
        layout: () => ({
          viewport: 1024,
          roster: 280,
          rosterCollapsed: false,
          panel: 0,
          panelPlacement: "hidden",
          chat: 744,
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
  await recordFeed.startFollowing();
  await runtime.selectGroup(primaryGroup);
  await waitFor(() =>
    expect(
      screen.getByRole("button", { name: `Open members of ${primaryGroup.name}` }),
    ).toBeTruthy(),
  );
  await waitFor(() => expect(view.container.querySelector("#group-stream-panel")).toBeTruthy());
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

  return { view, space, fake, runtime, chatState, emit, setTaskEvents };
}

function mainComposerInput(container: HTMLElement): HTMLTextAreaElement {
  const input = within(container).getByRole<HTMLTextAreaElement>("combobox");
  return input;
}

function mainComposerForm(container: HTMLElement): HTMLFormElement {
  const form = mainComposerInput(container).closest("form");
  if (!form) throw new Error("no composer form");
  return form;
}

describe("Group workspace messaging, mentions, files, handoffs, and composer slices", () => {
  it("reloads active Group Thread summaries when taskEvents advances", async () => {
    const { space, setTaskEvents } = await mountGroupWorkspace();
    const threadReads = () => space.asked.filter((name) => name === "group_threads_list").length;
    const before = threadReads();
    flush(() => setTaskEvents((count) => count + 1));
    await waitFor(() => expect(threadReads()).toBeGreaterThan(before));
    await drain();
    expect(threadReads()).toBe(before + 1);
  });

  it("sends resolved all-Bots addresses and carries every queued Run", async () => {
    const { view, space } = await mountGroupWorkspace();
    const input = mainComposerInput(view.container);
    expect(view.container.querySelector('input[type="file"]')).toBeTruthy();

    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const listbox = screen.getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /All Bots/ })));
    flush(() => fireEvent.input(input, { target: { value: "@all research" } }));
    fireEvent.submit(mainComposerForm(view.container));

    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@all research",
      all_bots: true,
    });
    await waitFor(() => expect(view.container.querySelector('[role="status"]')).toBeTruthy());
    expect(Object.keys(space.runs)).toHaveLength(2);
    expect(screen.getByRole("button", { name: "Attach a file" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Mention a Member or Bot" })).toBeNull();
  });

  it("uploads a Group File and sends it with the Message", async () => {
    const file: FileSummary = {
      id: "f-group",
      chat: "g1",
      name: "brief.txt",
      media_type: "text/plain",
      size: 4,
      sha256: "0".repeat(64),
      author: { kind: "user", id: "u1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
    };
    const upload = vi.spyOn(api, "uploadFile").mockResolvedValue(file);
    const { view, space } = await mountGroupWorkspace();
    const picked = new File(["brief"], "brief.txt", { type: "text/plain" });
    flush(() =>
      fireEvent.change(view.container.querySelector<HTMLInputElement>('input[type="file"]')!, {
        target: { files: [picked] },
      }),
    );
    await waitFor(() => expect(screen.getByText("brief.txt")).toBeTruthy());
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(upload).toHaveBeenCalledWith(
      "g1",
      picked,
      "brief.txt",
      "text/plain",
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    expect(space.sent[0]).toEqual({ chat: "g1", text: "", file: "f-group", files: ["f-group"] });
  });

  it("keeps a silent RunFinished reply null out of the stream and unread state", async () => {
    const { view, emit, chatState } = await mountGroupWorkspace();
    emit("neha.run.started", { chat: "g1", run: "r-silent", bot: "b1" });
    emit("neha.run.finished", {
      run: "r-silent",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    emit("neha.group.state_changed", { group: "g1", status: "idle" });
    await waitFor(() => expect(chatState.activeGroup?.status).toBe("idle"));
    expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(0);
    expect(chatState.unread.g1).toBeFalsy();
  });

  it("names each real author and routes a Reply to the Bot Message", async () => {
    const { view, space } = await mountGroupWorkspace({
      messages: [
        groupMessage("gm1", "I will review it.", "user", "u3"),
        groupMessage("gm2", "Send it over.", "bot", "b2", "2026-01-01T09:01:00.000Z"),
        groupMessage("gm3", "On it.", "user", "u1", "2026-01-01T09:02:00.000Z"),
      ],
    });
    const gm1 = view.container.querySelector<HTMLElement>('article[data-message="gm1"]')!;
    const gm2 = view.container.querySelector<HTMLElement>('article[data-message="gm2"]')!;
    const gm3 = view.container.querySelector<HTMLElement>('article[data-message="gm3"]')!;
    expect(gm1.textContent).toContain("Linus");
    expect(gm2.textContent).toContain("Quill");
    expect(gm3.textContent).toContain("Ada");

    flush(() => fireEvent.click(within(gm2).getByRole("button", { name: /^Reply to / })));
    const threadPane = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("#thread-pane");
      if (!found) throw new Error("no thread pane");
      return found;
    });
    const input = within(threadPane).getByRole<HTMLTextAreaElement>("combobox");
    flush(() => fireEvent.input(input, { target: { value: "Follow up" } }));
    fireEvent.submit(input.closest("form")!);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "Follow up", reply_to: "gm2" });
  });

  it("renders a handoff as a marker on its ordinary Group Message", async () => {
    const message: Message = {
      ...groupMessage("gm-handoff", "Review the draft.", "bot", "b2"),
      handoff: {
        root: "root-1",
        hop: 2,
        path: ["b1", "b2", "b3"],
        command: "command-1",
      },
    };
    const { view } = await mountGroupWorkspace({
      messages: [message],
      setup: (space) => {
        space.extraBots = [space.otherBot, space.thirdBot];
      },
    });
    const article = view.container.querySelector<HTMLElement>(
      'article[data-message="gm-handoff"]',
    )!;
    expect(article.textContent).toContain("Quill to Sage");
    expect(article.textContent).toContain("Hop 2");
    expect(article.textContent).toContain("Scout / Quill / Sage");
    expect(article.textContent).toContain("Review the draft.");
    expect(article.textContent).toContain("Quill");
    expect(view.container.querySelectorAll("article[data-message]")).toHaveLength(1);
  });

  it("keeps a live handoff projection on the Message it names", async () => {
    const { view, emit } = await mountGroupWorkspace();
    emit(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-live-handoff",
        text: "Take it from here.",
        file: null,
        run: null,
        runs: ["r-live"],
        mentions: ["b2"],
        all_bots: false,
        reply_to: null,
        handoff: {
          root: "root-1",
          hop: 1,
          path: ["b1", "b2"],
          command: "command-1",
        },
      },
      { kind: "bot", id: "b1" },
    );
    const article = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(
        'article[data-message="gm-live-handoff"]',
      );
      if (!found) throw new Error("no live handoff message");
      return found;
    });
    expect(article.textContent).toContain("Scout to Quill");
    expect(article.textContent).toContain("Hop 1");
    expect(article.textContent).not.toContain("Scout / Quill");
  });

  it("marks a deleted Bot in Group authors and handoff chains", async () => {
    const message: Message = {
      ...groupMessage("gm-deleted-bot", "Pass it on.", "bot", "b1"),
      handoff: {
        root: "root-1",
        hop: 1,
        path: ["b1", "b2"],
        command: "command-1",
      },
    };
    const { view, space, emit } = await mountGroupWorkspace({ messages: [message] });
    const group = space.groups[0]!;
    group.members = group.members.filter(
      (member) => member.member.kind !== "bot" || member.member.id !== "b1",
    );
    group.deleted_bots = [{ bot: "b1", name: "Scout" }];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    emit("neha.group.member_removed", {
      group: "g1",
      member: { kind: "bot", id: "b1" },
      removed_by: "u1",
    });
    emit("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });

    await waitFor(() =>
      expect(
        view.container.querySelector('article[data-message="gm-deleted-bot"]')?.textContent,
      ).toContain("Scout (deleted)"),
    );
    const article = view.container.querySelector<HTMLElement>(
      'article[data-message="gm-deleted-bot"]',
    )!;
    expect(article.textContent).toContain("Scout (deleted) to Quill");
    expect(article.textContent).toContain("Pass it on.");
  });

  it("refreshes a Group Page Card when its Bot is deleted", async () => {
    const page = pageOf({ id: "pg-group", chat: "g1" });
    const message: Message = {
      ...groupMessage("gm-page", "The report is ready.", "bot", "b1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const { view, space, emit } = await mountGroupWorkspace({
      messages: [message],
      setup: (s) => {
        s.pages = [page];
      },
    });
    await waitFor(() =>
      expect(view.container.querySelector(`button[data-page="${page.id}"]`)).toBeTruthy(),
    );
    const reads = space.pageShows.length;
    space.pages = [];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    emit("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });

    await waitFor(() =>
      expect(view.container.querySelector(`button[data-page="${page.id}"]`)).toBeNull(),
    );
    expect(space.pageShows.length).toBeGreaterThan(reads);
    expect(view.container.querySelector('article[data-message="gm-page"]')?.textContent).toContain(
      "Private",
    );
  });

  it("closes an open Page viewer when its Bot is deleted", async () => {
    const page = pageOf({ id: "pg-open", chat: "g1" });
    const message: Message = {
      ...groupMessage("gm-open-page", "Open the report.", "bot", "b1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const { view, space, emit } = await mountGroupWorkspace({
      messages: [message],
      setup: (s) => {
        s.pages = [page];
      },
    });
    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>(
        `button[data-page="${page.id}"]`,
      );
      if (!found) throw new Error("no page card");
      return found;
    });
    flush(() => fireEvent.click(card));
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeTruthy(),
    );
    space.pages = [];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    emit("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeNull(),
    );
  });

  it("sends User mentions as ids without starting a Bot", async () => {
    const { view, space } = await mountGroupWorkspace();
    const input = mainComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const listbox = screen.getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /Linus/ })));
    flush(() => fireEvent.input(input, { target: { value: "@Linus please review" } }));
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@Linus please review",
      mentions: ["u3"],
    });
    expect(Object.keys(space.runs)).toHaveLength(0);
  });

  it("drops a selected mention when its text is removed", async () => {
    const { view, space } = await mountGroupWorkspace();
    const input = mainComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const listbox = screen.getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /Scout/ })));
    flush(() => fireEvent.input(input, { target: { value: "work" } }));
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "work" });
  });

  it("sends a new Group message in place without opening a Thread", async () => {
    const { view, space } = await mountGroupWorkspace();
    const input = mainComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "A new Thread" } }));
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "A new Thread" });
    await waitFor(() =>
      expect(view.container.querySelector("#group-stream-panel")?.textContent).toContain(
        "A new Thread",
      ),
    );
    expect(view.container.querySelector("#thread-pane")).toBeNull();
  });

  it("keeps the Group composer live for consecutive in-place messages", async () => {
    const { view, space } = await mountGroupWorkspace();
    const input = mainComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "Alpha root" } }));
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(view.container.querySelector("#thread-pane")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(mainComposerInput(view.container)));

    flush(() => fireEvent.input(input, { target: { value: "Beta root" } }));
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(view.container.querySelector("#thread-pane")).toBeNull();
    expect(space.sent).toEqual([
      { chat: "g1", text: "Alpha root" },
      { chat: "g1", text: "Beta root" },
    ]);
  });

  it("keeps a mention on a new draft typed while an earlier Group send is in flight", async () => {
    const { view, space } = await mountGroupWorkspace();
    const input = mainComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "@S" } }));
    const listbox = screen.getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /Scout/ })));
    flush(() => fireEvent.input(input, { target: { value: "@Scout first" } }));
    space.holdSends();
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.input(input, { target: { value: "@Scout second" } }));
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();
    expect(mainComposerInput(view.container).value).toBe("@Scout second");

    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(space.sent[1]).toEqual({
      chat: "g1",
      text: "@Scout second",
      mentions: ["b1"],
    });
  });

  it("keeps all-Bots routing on a new draft typed while an earlier Group send is in flight", async () => {
    const { view, space } = await mountGroupWorkspace();
    const input = mainComposerInput(view.container);
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const listbox = screen.getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /All Bots/ })));
    flush(() => fireEvent.input(input, { target: { value: "@all first" } }));
    space.holdSends();
    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.input(input, { target: { value: "@all second" } }));
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();
    expect(mainComposerInput(view.container).value).toBe("@all second");

    fireEvent.submit(mainComposerForm(view.container));
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(space.sent[1]).toEqual({
      chat: "g1",
      text: "@all second",
      all_bots: true,
    });
  });

  it("keeps a Group Chat's Files as the original cards without single-Chat groups", async () => {
    const base = groupMessage("gm-files", "", "bot", "b1");
    const message: Message = {
      ...base,
      files: ["gf1", "gf2", "gf3", "gf4"],
      file: "gf1",
    };
    const { view } = await mountGroupWorkspace({
      messages: [message],
      setup: (space) => {
        space.files.push(
          fileOf({
            id: "gf1",
            chat: "g1",
            name: "一.pdf",
            media_type: "application/pdf",
            size: 2048,
          }),
          fileOf({
            id: "gf2",
            chat: "g1",
            name: "二.pdf",
            media_type: "application/pdf",
            size: 2048,
          }),
          fileOf({
            id: "gf3",
            chat: "g1",
            name: "三.pdf",
            media_type: "application/pdf",
            size: 2048,
          }),
          fileOf({
            id: "gf4",
            chat: "g1",
            name: "四.pdf",
            media_type: "application/pdf",
            size: 2048,
          }),
        );
      },
    });
    const links = await waitFor(() => {
      const found = [
        ...view.container.querySelectorAll<HTMLAnchorElement>('a[href^="/api/files/gf"]'),
      ];
      expect(found).toHaveLength(4);
      return found;
    });
    expect(screen.getByText("一.pdf")).toBeTruthy();
    expect(screen.getByText("二.pdf")).toBeTruthy();
    expect(screen.getByText("三.pdf")).toBeTruthy();
    expect(screen.getByText("四.pdf")).toBeTruthy();
    for (const link of links) {
      expect(link.getAttribute("href")).toMatch(/^\/api\/files\/gf[1-4]$/);
    }
  });

  it("names the sole subscribed Bot in the Group composer placeholder", async () => {
    const soloSubscribedGroup: Group = {
      ...groupFixture(),
      members: [
        { member: { kind: "user", id: "u1" }, added_by: "u1", role: "manage" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u1",
          role: "post",
          subscription: "new_threads",
        },
      ],
    };
    await mountGroupWorkspace({ group: soloSubscribedGroup });
    const input = await waitFor(() => screen.getByRole("combobox", { name: "Message Scout…" }));
    expect(input.getAttribute("placeholder")).toBe("Message Scout…");
  });

  it("keeps the generic Group composer placeholder when not a sole subscribed Bot", async () => {
    const mentionsOnlyGroup: Group = {
      ...groupFixture(),
      members: [
        { member: { kind: "user", id: "u1" }, added_by: "u1", role: "manage" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u1",
          role: "post",
          subscription: "mentions",
        },
      ],
    };
    await mountGroupWorkspace({ group: mentionsOnlyGroup });
    const input = await waitFor(() => screen.getByRole("combobox", { name: "Message…" }));
    expect(input.getAttribute("placeholder")).toBe("Message…");
  });
});
