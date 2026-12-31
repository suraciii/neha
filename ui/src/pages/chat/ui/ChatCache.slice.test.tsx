// Direct ChatPage slice tests for the Conversation cache: instant cached
// hydration and silent revalidation, Path 1 no-op, inactive live updates,
// out-of-order reads, deep-link focus, refresh failure/retry, access-loss
// eviction, cold failure, gap handling, and backToList cache retention —
// backed by `createFakeSpace()` + `stubApi({ space })` with zero CSS selectors.
import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Author,
  Commands,
  Computer,
  EventKind,
  Message,
  Model,
  Provider,
  RecordEvent,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  clearQuotaDismissals,
  clearStoredDrafts,
  loadStoredDrafts,
  persistDraft,
} from "@/shared/lib/browser";
import { messageFor } from "@/shared/lib/errors";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { drain, stubApi, type View } from "@/test/view";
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
  flush(() => setLocale("en-US"));
  document.body.replaceChildren();
  localStorage.clear();
  sessionStorage.clear();
  clearStoredDrafts();
  clearQuotaDismissals();
  history.replaceState(null, "", "/");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

async function mountCacheChat(
  options: {
    setup?: (space: FakeSpace) => void;
    autoSelect?: boolean;
    loadWorkspace?: boolean;
    startFollowing?: boolean;
  } = {},
) {
  const fake = createFakeSpace();
  const { space } = fake;
  options.setup?.(space);
  stubApi({ space });

  const viewport = stubMatchMedia({ width: 1024, theme: "light" });
  const commands = fake.createCommands() as unknown as Commands;
  const [account] = createSignal<Account>(space.account as Account);
  const [providers, setProviders] = createSignal<Provider[]>(space.providers);
  const [models, setModels] = createSignal<Model[]>(space.models);
  const [workspace, setWorkspace] = createSignal<"opening" | "ready" | "failed">("ready");
  const [readFailed, setReadFailed] = createSignal(false);
  const [shellError, setShellError] = createSignal<unknown>(null);
  const errorText = () => (shellError() ? messageFor(shellError()) : null);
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
    if ("error" in patch) setShellError(patch.error ?? null);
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

  const follow = options.startFollowing === false ? Promise.resolve() : recordFeed.startFollowing();
  if (options.loadWorkspace !== false) await recordFeed.loadWorkspace(false);
  await follow;
  if (options.autoSelect !== false) {
    await runtime.selectChat(space.chat);
    await waitFor(() => expect(view.container.querySelector("form textarea")).toBeTruthy());
    await waitFor(() => expect(chatState.conversationLoaded).toBe(true));
    await drain();
  }

  const emit = (kind: EventKind, data: Record<string, unknown>, author?: Author) => {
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

  return { view, space, fake, runtime, chatState, emit };
}

function message(
  id: string,
  chat: string,
  seq: string,
  text: string,
  author: "user" | "bot" = "user",
): Message {
  return {
    id,
    chat,
    author:
      author === "bot"
        ? { kind: "bot", id: chat === "h1" ? "b1" : "b2" }
        : { kind: "user", id: "u1" },
    acting: author === "bot" ? "u1" : null,
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq,
    run: null,
    file: null,
  };
}

function twoChats(space: FakeSpace): void {
  space.chats = [space.chat, space.otherChat];
  space.extraBots = [space.otherBot];
}

function chatTitle(view: View): string {
  return view.getByRole("heading", { level: 1 }).textContent ?? "";
}

function loading(view: View): HTMLElement | null {
  return view.queryByText("Loading…");
}

function messageRow(view: View, id: string): HTMLElement | null {
  return view.baseElement.querySelector<HTMLElement>(`article[data-message="${id}"]`);
}

function chatReads(space: FakeSpace): number {
  return space.asked.filter((name) => name === "chat_read").length;
}

describe("ChatPage conversation cache slice", () => {
  it("switches back to a cached Bot without a loading flash and merges in place", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [
          message("m1", "h1", "1", "Hello Scout"),
          message("m2", "h1", "2", "Hi there", "bot"),
        ];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));
    await waitFor(() => expect(messageRow(view, "m3")).toBeTruthy());

    const release = space.holdCommand("chat_read");
    try {
      const pending = runtime.selectChat(space.chat);
      flush();
      expect(chatState.activeChat?.id).toBe("h1");
      expect(loading(view)).toBeNull();
      const row = messageRow(view, "m1");
      expect(row?.textContent).toContain("Hello Scout");
      expect(messageRow(view, "m2")).toBeTruthy();
      release();
      await pending;
      await waitFor(() => expect(messageRow(view, "m1")).toBe(row));
      expect(loading(view)).toBeNull();
    } finally {
      release();
    }
  });

  it("does not reload or flash loading when the open Bot is clicked again", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    const reads = chatReads(space);
    const frames = space.frames.length;
    const pending = runtime.selectChat(space.chat);
    flush();
    expect(chatState.activeChat?.id).toBe("h1");
    await pending;
    expect(loading(view)).toBeNull();
    expect(chatReads(space)).toBe(reads);
    expect(space.frames.length).toBe(frames);
  });

  it("shows a Message that arrived while another Bot was open as soon as the cached Bot returns", async () => {
    const { view, space, runtime, chatState, emit } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(messageRow(view, "m3")).toBeTruthy());

    space.messages.push(message("m-new", "h1", "2", "Fresh in Scout", "bot"));
    emit(
      "neha.message.added",
      {
        chat: "h1",
        message: "m-new",
        text: "Fresh in Scout",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
      },
      { kind: "bot", id: "b1" },
    );
    await drain();
    expect(chatState.unread.h1).toBe(true);

    const release = space.holdCommand("chat_read");
    try {
      const pending = runtime.selectChat(space.chat);
      flush();
      expect(loading(view)).toBeNull();
      expect(messageRow(view, "m-new")?.textContent).toContain("Fresh in Scout");
      expect(chatState.unread.h1).not.toBe(true);
      release();
      await pending;
      expect(loading(view)).toBeNull();
      expect(messageRow(view, "m-new")).toBeTruthy();
    } finally {
      release();
    }
  });

  it("keeps the newly selected cached Bot when a slower cold read answers later", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    let releaseB!: () => void;
    const gateB = new Promise<void>((resolve) => {
      releaseB = resolve;
    });
    space.chatDelay = async (chatId) => {
      if (chatId === "h2") await gateB;
    };
    try {
      const cold = runtime.selectChat(space.otherChat);
      flush();
      expect(chatTitle(view)).toContain("Quill");
      const hot = runtime.selectChat(space.chat);
      flush();
      expect(loading(view)).toBeNull();
      expect(messageRow(view, "m1")).toBeTruthy();
      releaseB();
      await cold;
      await hot;
      await new Promise((resolve) => setTimeout(resolve, 0));
      await drain();
      expect(chatState.activeChat?.id).toBe("h1");
      expect(chatTitle(view)).toContain("Scout");
      expect(messageRow(view, "m1")).toBeTruthy();
      expect(messageRow(view, "m3")).toBeNull();
    } finally {
      releaseB();
      space.chatDelay = null;
    }
  });

  it("waits for the authoritative read before focusing a deep-linked Message absent from the cache", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));
    const scrolled: string[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView(this: Element) {
      const article = this.closest("[data-message]");
      const id = article?.getAttribute("data-message") ?? this.getAttribute("data-message");
      if (id) scrolled.push(id);
    };
    try {
      space.messages.push(message("m-new", "h1", "2", "Deep link target", "bot"));
      const release = space.holdCommand("chat_read");
      try {
        const pending = runtime.selectChat(space.chat, null, "m-new");
        flush();
        expect(loading(view)).toBeNull();
        expect(messageRow(view, "m1")).toBeTruthy();
        await new Promise((resolve) => setTimeout(resolve, 0));
        expect(messageRow(view, "m-new")).toBeNull();
        expect(scrolled).not.toContain("m-new");
        release();
        await pending;
        await waitFor(() => expect(messageRow(view, "m-new")).toBeTruthy());
        await waitFor(() => expect(scrolled).toContain("m-new"));
      } finally {
        release();
      }
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
  });

  it("keeps cached Messages and shows a persistent retry banner when the background refresh fails", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));
    space.refuse.chat_read = new ProtocolError("timeout", "The Space did not answer in time.");
    try {
      await runtime.selectChat(space.chat);
      expect(loading(view)).toBeNull();
      expect(await waitFor(() => view.getByText("Messages may be out of date."))).toBeTruthy();
      expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
      expect(messageRow(view, "m1")?.textContent).toContain("Hello Scout");
      expect(loading(view)).toBeNull();

      delete space.refuse.chat_read;
      view.getByRole("button", { name: "Try again" }).click();
      await waitFor(() => expect(view.queryByText("Messages may be out of date.")).toBeNull());
      expect(messageRow(view, "m1")).toBeTruthy();
    } finally {
      delete space.refuse.chat_read;
    }
  });

  it("evicts cached content, hides loading, and shows the error when access is lost during a background refresh", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));
    space.refuse.chat_read = new ProtocolError("forbidden", "no access");
    try {
      await runtime.selectChat(space.chat);
      await waitFor(() => expect(messageRow(view, "m1")).toBeNull());
      expect(loading(view)).toBeNull();
      expect(view.queryByText("Messages may be out of date.")).toBeNull();
      await waitFor(() => expect(view.getByText("Couldn’t load messages")).toBeTruthy());
      expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
      expect(view.queryByText("Opening the Chat…")).toBeNull();
      expect(view.queryByText("What would you like me to help with today?")).toBeNull();
      delete space.refuse.chat_read;
      const release = space.holdCommand("chat_read");
      try {
        view.getByRole("button", { name: "Try again" }).click();
        flush();
        await waitFor(() => expect(loading(view)).toBeTruthy());
        release();
        await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
        await waitFor(() => expect(loading(view)).toBeNull());
      } finally {
        release();
      }
    } finally {
      delete space.refuse.chat_read;
    }
  });

  it("evicts a cached Conversation when a background refresh learns access was lost after the reader switched away", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());

    space.messages.push(message("m2", "h1", "2", "Fresh in Scout", "bot"));
    const releaseAux = space.holdCommand("bot_show");
    try {
      const refresh = runtime.retryConversationRefresh(false);
      // The core read lands first; the held bot_show keeps the auxiliary read pending.
      await waitFor(() => expect(messageRow(view, "m2")).toBeTruthy());

      await runtime.selectChat(space.otherChat);
      await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));

      space.refuse.bot_show = new ProtocolError("forbidden", "no access");
      releaseAux();
      await refresh;
      delete space.refuse.bot_show;

      // The switch target stays live, while the switched-away Chat lost its cache.
      expect(chatState.activeChat?.id).toBe("h2");
      expect(messageRow(view, "m3")).toBeTruthy();

      const releaseCore = space.holdCommand("chat_read");
      try {
        const reselect = runtime.selectChat(space.chat);
        flush();
        expect(chatState.conversationLoadState).toBe("loading");
        expect(messageRow(view, "m1")).toBeNull();
        releaseCore();
        await reselect;
        await waitFor(() => expect(messageRow(view, "m2")).toBeTruthy());
      } finally {
        releaseCore();
      }
    } finally {
      delete space.refuse.bot_show;
      releaseAux();
    }
  });

  it("evicts a Conversation whose late auxiliary read loses access after the reader switched away", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());

    const releaseAux = space.holdCommand("bot_show");
    try {
      const opening = runtime.selectChat(space.otherChat);
      // The core read lands first; the held bot_show keeps the auxiliary read pending.
      await waitFor(() => expect(messageRow(view, "m3")).toBeTruthy());

      await runtime.selectChat(space.chat);
      await waitFor(() => expect(chatState.activeChat?.id).toBe("h1"));

      space.refuse.bot_show = new ProtocolError("not_found", "no such Bot");
      releaseAux();
      await opening;
      delete space.refuse.bot_show;

      // The switch target stays live, while the switched-away Chat lost its cache.
      expect(chatState.activeChat?.id).toBe("h1");
      expect(messageRow(view, "m1")).toBeTruthy();

      const releaseCore = space.holdCommand("chat_read");
      try {
        const reselect = runtime.selectChat(space.otherChat);
        flush();
        expect(chatState.conversationLoadState).toBe("loading");
        expect(messageRow(view, "m3")).toBeNull();
        releaseCore();
        await reselect;
        await waitFor(() => expect(messageRow(view, "m3")).toBeTruthy());
      } finally {
        releaseCore();
      }
    } finally {
      delete space.refuse.bot_show;
      releaseAux();
    }
  });

  it("marks a cold open failed without a loading flash or empty state, and does not cache an empty Conversation", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      autoSelect: false,
      loadWorkspace: false,
      startFollowing: false,
      setup: (space) => {
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
      },
    });
    space.refuse.chat_read = new ProtocolError("timeout", "The Space did not answer in time.");
    try {
      await runtime.selectChat(space.chat);
      expect(chatState.conversationLoadState).toBe("failed");
      expect(loading(view)).toBeNull();
      expect(messageRow(view, "m1")).toBeNull();
      await waitFor(() => expect(view.getByText("Couldn’t load messages")).toBeTruthy());
      expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
      expect(view.queryByText("Opening the Chat…")).toBeNull();
      expect(view.queryByText("What would you like me to help with today?")).toBeNull();
      delete space.refuse.chat_read;
      const release = space.holdCommand("chat_read");
      try {
        view.getByRole("button", { name: "Try again" }).click();
        flush();
        await waitFor(() => expect(loading(view)).toBeTruthy());
        release();
        await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
        await waitFor(() => expect(loading(view)).toBeNull());
      } finally {
        release();
      }
    } finally {
      delete space.refuse.chat_read;
    }
  });

  it("stops patching a cached Conversation after a non-resumed snapshot until a full read", async () => {
    const { view, space, runtime, chatState, emit } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));

    space.handlers?.onSnapshot?.([], "snap", false);
    await new Promise((resolve) => setTimeout(resolve, 0));
    await drain();
    space.messages.push(message("m-new", "h1", "2", "After gap", "bot"));
    emit(
      "neha.message.added",
      {
        chat: "h1",
        message: "m-new",
        text: "After gap",
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
      },
      { kind: "bot", id: "b1" },
    );
    await drain();

    const release = space.holdCommand("chat_read");
    try {
      const pending = runtime.selectChat(space.chat);
      flush();
      expect(loading(view)).toBeNull();
      expect(messageRow(view, "m1")).toBeTruthy();
      expect(messageRow(view, "m-new")).toBeNull();
      release();
      await pending;
      await waitFor(() => expect(messageRow(view, "m-new")).toBeTruthy());
    } finally {
      release();
    }
  });

  it("retains the cached Conversation after backToList and re-enters without a loading flash", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    runtime.backToList();
    flush();
    await waitFor(() => expect(chatState.activeChat).toBeNull());
    expect(chatState.conversationLoadState).toBe("idle");

    const release = space.holdCommand("chat_read");
    try {
      const pending = runtime.selectChat(space.chat);
      flush();
      expect(chatState.activeChat?.id).toBe("h1");
      expect(chatState.conversationLoadState).toBe("ready");
      expect(loading(view)).toBeNull();
      expect(messageRow(view, "m1")?.textContent).toContain("Hello Scout");
      release();
      await pending;
      expect(loading(view)).toBeNull();
      expect(messageRow(view, "m1")).toBeTruthy();
    } finally {
      release();
    }
  });

  it("restores a stored draft without sending it and clears stored drafts on session reset", async () => {
    let accountId = "";
    const { view, space, runtime, chatState } = await mountCacheChat({
      autoSelect: false,
      setup: (space) => {
        accountId = space.account.id;
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        persistDraft(space.account.id, "draft", space.chat.id, "Restored draft");
      },
    });
    await runtime.selectChat(space.chat);
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    const input = view.container.querySelector<HTMLTextAreaElement>("form textarea");
    if (!input) throw new Error("no composer");
    await waitFor(() => expect(input.value).toBe("Restored draft"));
    expect(space.messages).toHaveLength(1);
    expect(chatState.messages).toHaveLength(1);
    runtime.resetSession();
    expect(loadStoredDrafts(accountId).drafts).toEqual({});
  });

  it("evicts both conversation and thread caches when a switched-away read fails with 403/404", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    // Seed a cached thread under h1 so we verify both caches are evicted together.
    runtime.threadCache.saveThread("h1", "t1", {
      messages: [message("t1", "h1", "1", "Cached thread")],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));

    // Return to h1 (hot hit), hold its core read, switch away back to h2,
    // then refuse h1's held core read with forbidden.
    const releaseCore = space.holdCommand("chat_read");
    try {
      const pending = runtime.selectChat(space.chat);
      flush();
      expect(chatState.activeChat?.id).toBe("h1");
      await runtime.selectChat(space.otherChat);
      flush();
      expect(chatState.activeChat?.id).toBe("h2");
      space.refuse.chat_read = new ProtocolError("forbidden", "access revoked");
      releaseCore();
      await pending;
      delete space.refuse.chat_read;
      await drain();
    } finally {
      delete space.refuse.chat_read;
      releaseCore();
    }

    expect(runtime.threadCache.getThread("h1", "t1")).toBeUndefined();
    // Re-opening h1 must no longer hydrate the evicted snapshot.
    const holdCheck = space.holdCommand("chat_read");
    try {
      const reopen = runtime.selectChat(space.chat);
      flush();
      expect(chatState.conversationLoadState).toBe("loading");
      holdCheck();
      await reopen;
    } finally {
      holdCheck();
    }
  });

  it("evicts both conversation and thread caches when a switched-away aux read returns 403/404", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());
    runtime.threadCache.saveThread("h1", "t1", {
      messages: [message("t1", "h1", "1", "Cached thread")],
      hasEarlierMessages: false,
      olderCursor: null,
    });
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));

    // Return to h1 (hot hit), hold its aux file_list read, switch away back to h2,
    // then refuse h1's held aux read with 404.
    const releaseAux = space.holdCommand("file_list");
    try {
      const pending = runtime.selectChat(space.chat);
      flush();
      await new Promise((resolve) => setTimeout(resolve, 0));
      await runtime.selectChat(space.otherChat);
      flush();
      expect(chatState.activeChat?.id).toBe("h2");
      space.refuse.file_list = new ProtocolError("not_found", "chat gone");
      releaseAux();
      await pending;
      delete space.refuse.file_list;
      await drain();
    } finally {
      delete space.refuse.file_list;
      releaseAux();
    }

    expect(runtime.threadCache.getThread("h1", "t1")).toBeUndefined();
    const holdCheck = space.holdCommand("chat_read");
    try {
      const reopen = runtime.selectChat(space.chat);
      flush();
      expect(chatState.conversationLoadState).toBe("loading");
      holdCheck();
      await reopen;
    } finally {
      holdCheck();
    }
  });

  it("does not resurrect an evicted active Chat on leave while still saving a non-evicted one", async () => {
    const { view, space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(messageRow(view, "m1")).toBeTruthy());

    // Remove h1 from the authoritative Chat list and trigger a calibration
    // refresh (via snapshot) so evictMissing invalidates h1 while it is open.
    space.chats = [space.otherChat];
    space.handlers?.onSnapshot?.([], "snap-evict", false);
    await new Promise((resolve) => setTimeout(resolve, 0));
    await drain();

    // Switching away from the evicted Chat must not re-save its snapshot.
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));

    // Re-opening h1 must start cold (loading) instead of hydrating the stale snapshot.
    const holdH1 = space.holdCommand("chat_read");
    try {
      const reopenH1 = runtime.selectChat(space.chat);
      flush();
      expect(chatState.conversationLoadState).toBe("loading");
      holdH1();
      await reopenH1;
    } finally {
      holdH1();
    }

    // By contrast, h2 was NOT evicted, so returning to h2 hydrates hot immediately.
    const holdH2 = space.holdCommand("chat_read");
    try {
      const reopenH2 = runtime.selectChat(space.otherChat);
      flush();
      expect(chatState.conversationLoadState).toBe("ready");
      expect(messageRow(view, "m3")).toBeTruthy();
      holdH2();
      await reopenH2;
    } finally {
      holdH2();
    }
  });

  it("clears cached Bot and Computer on hydration when the live Chat marks bot_usable false", async () => {
    const { space, runtime, chatState } = await mountCacheChat({
      setup: (space) => {
        twoChats(space);
        space.bot = { ...space.bot, owner: "u2", access: { kind: "everyone" } };
        space.messages = [message("m1", "h1", "1", "Hello Scout")];
        space.otherMessages = [message("m3", "h2", "1", "Other chat")];
      },
    });
    await waitFor(() => expect(chatState.activeBot?.id).toBe("b1"));
    await runtime.selectChat(space.otherChat);
    await waitFor(() => expect(chatState.activeChat?.id).toBe("h2"));

    // Revoke access to the shared Bot so chat_list returns bot_usable: false.
    space.bot = { ...space.bot, access: { kind: "owner_only" } };
    space.handlers?.onSnapshot?.([], "snap-unusable", false);
    await waitFor(() =>
      expect(chatState.chats.find((entry) => entry.id === "h1")?.bot_usable).toBe(false),
    );

    const holdH1 = space.holdCommand("chat_read");
    try {
      const liveH1 = chatState.chats.find((entry) => entry.id === "h1");
      if (!liveH1) throw new Error("expected h1 in chats");
      const reopenH1 = runtime.selectChat(liveH1);
      flush();
      expect(chatState.activeChat?.id).toBe("h1");
      expect(chatState.conversationLoadState).toBe("ready");
      expect(chatState.activeBot).toBeNull();
      expect(chatState.activeComputer).toBeNull();
      holdH1();
      await reopenH1;
    } finally {
      holdH1();
    }
  });
});
