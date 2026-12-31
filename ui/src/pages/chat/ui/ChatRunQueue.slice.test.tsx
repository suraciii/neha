// Direct ChatPage slice tests for Run queue tracking, run_show restoration &
// race guards, concurrent Run isolation, live record refreshes, quote undo,
// linked passage reads, and Load earlier pagination — backed by
// `createFakeSpace()` + `stubApi({ space })` with zero CSS class selectors.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Author,
  Commands,
  Computer,
  EventKind,
  FileSummary,
  Message,
  Model,
  Provider,
  RecordEvent,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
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
  history.replaceState(null, "", "/");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function request(id: string, chat: string, run: string, text = "earlier"): Message {
  return {
    id,
    chat,
    author: { kind: "user", id: "u1" },
    acting: null,
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run,
    file: null,
  };
}

function reply(id: string, chat: string, run: string, text: string): Message {
  return {
    id,
    chat,
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text,
    at: "2026-01-01T00:00:01.000Z",
    seq: "2",
    run,
    file: null,
  };
}

async function mountSingleChat(setup?: (space: FakeSpace) => void) {
  const fake = createFakeSpace();
  const { space } = fake;
  setup?.(space);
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

  await recordFeed.loadWorkspace(false);
  await recordFeed.startFollowing();
  await runtime.selectChat(space.chat);
  await waitFor(() => expect(view.container.querySelector("form textarea")).toBeTruthy());
  await waitFor(() => expect(chatState.conversationLoaded).toBe(true));
  await drain();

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

  const startRun = (run: string) => {
    space.runs[run] = { status: "running" };
    emit("neha.run.started", {
      chat: space.chat.id,
      run,
      bot: space.bot.id,
      command: "c1",
      message: "m1",
    });
  };

  const finishRun = (run: string, replyMessage: Message | null = null) => {
    space.runs[run] = { status: "succeeded" };
    if (replyMessage) {
      space.messages.push(replyMessage);
      emit("neha.message.added", {
        chat: replyMessage.chat,
        message: replyMessage.id,
        text: replyMessage.text,
        file: null,
        run,
      });
    }
    emit("neha.run.finished", {
      run,
      status: "succeeded",
      reply: replyMessage?.id ?? null,
      usage: null,
      error: null,
    });
  };

  return { view, space, fake, runtime, chatState, emit, startRun, finishRun };
}

function composerInput(view: View): HTMLTextAreaElement {
  const input = view.container.querySelector<HTMLTextAreaElement>("textarea");
  if (!input) throw new Error("no composer textarea");
  return input;
}

function composerForm(view: View): HTMLFormElement {
  const form = composerInput(view).closest("form");
  if (!form) throw new Error("no composer form");
  return form;
}

function attachButton(view: View): HTMLButtonElement {
  return within(composerForm(view)).getByRole<HTMLButtonElement>("button", {
    name: "Attach a file",
  });
}

function type(view: View, text: string) {
  flush(() => fireEvent.input(composerInput(view), { target: { value: text } }));
}

function submit(view: View) {
  fireEvent.submit(composerForm(view));
}

function queueText(view: View): string | undefined {
  return view.queryByRole("button", { name: /^(Queued|Offline)/ })?.textContent ?? undefined;
}

function activityCard(view: View): HTMLElement | null {
  return view.baseElement.querySelector<HTMLElement>("article[data-run]");
}

describe("ChatPage Run queue, live refresh, quotes, and pagination slice", () => {
  it("does not unlock the active Chat when another Run finishes", async () => {
    const { view, emit } = await mountSingleChat((space) => {
      space.messages.push({ ...request("m1", "h1", "r1", "please work"), run: null });
    });
    emit("neha.run.started", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(activityCard(view)).toBeTruthy());

    emit("neha.run.finished", { run: "another-run", status: "failed", error: "nope" });
    expect(activityCard(view)).toBeTruthy();

    emit("neha.run.finished", { run: "r1", status: "failed", error: "nope" });
    await waitFor(() => expect(activityCard(view)?.textContent).toContain("Failed"));
    const header = view.container.querySelector("header")!;
    expect(header.textContent).toContain("Failed");
    expect(within(activityCard(view)!).getByRole("alert").textContent).toContain("nope");
  });

  it("refreshes the Chat from a live record event", async () => {
    const { view, space } = await mountSingleChat();
    expect(space.handlers).not.toBeNull();
    space.messages.push({
      id: "m-live",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Live reply",
      at: "2026-01-01T00:00:01.000Z",
      seq: "8",
      run: null,
      file: null,
    });
    space.handlers?.onEvent?.({
      seq: "8",
      kind: "neha.message.added",
      version: 1,
      at: "2026-01-01T00:00:01.000Z",
      author: { kind: "bot", id: "b1" },
      data: { chat: "h1", message: "m-live", text: "Live reply", file: null, run: null },
    } as unknown as RecordEvent);

    await waitFor(() => expect(view.baseElement.textContent).toContain("Live reply"));
  });

  it("shows how many requests are ahead while the Run waits", async () => {
    const { view, space, emit } = await mountSingleChat();
    space.chatDelay = () => new Promise<void>(() => undefined);
    type(view, "hello");
    submit(view);

    await waitFor(() => expect(queueText(view)).toBe("Queued"));

    space.runs.r1 = { status: "queued", position: 4 };
    emit("neha.run.queued", { chat: "h1", run: "r1", bot: "b1", command: "c1", message: "m1" });
    await waitFor(() => expect(queueText(view)).toBe("Queued · 3 ahead"));

    space.runs.r1 = { status: "queued", position: 1 };
    emit("neha.run.finished", { run: "r0", status: "succeeded" });
    await waitFor(() => expect(queueText(view)).toBe("Queued"));
  });

  it("restores a waiting Run when its Chat opens", async () => {
    const { view, finishRun } = await mountSingleChat((space) => {
      space.messages.push(request("m1", "h1", "r9"));
      space.runs.r9 = { status: "queued", position: 3 };
    });

    await waitFor(() => expect(queueText(view)).toBe("Queued · 2 ahead"));
    expect(activityCard(view)).toBeNull();
    expect(composerInput(view).disabled).toBe(false);
    expect(attachButton(view).disabled).toBe(false);
    // The queue place says enough; no second status caption beside it.
    expect(view.queryAllByRole("button", { name: /^Queued/ })).toHaveLength(1);
    expect(composerForm(view).querySelectorAll('[role="status"]')).toHaveLength(0);

    finishRun("r9");
    await waitFor(() => expect(queueText(view)).toBeUndefined());
    expect(composerInput(view).disabled).toBe(false);
    expect(attachButton(view).disabled).toBe(false);
  });

  it("restores the newest request, not a later Bot reply", async () => {
    const { view, space } = await mountSingleChat((space) => {
      space.messages.push(
        request("m1", "h1", "r1"),
        request("m2", "h1", "r2"),
        reply("m3", "h1", "r1", "first done"),
      );
      space.runs.r1 = { status: "succeeded" };
      space.runs.r2 = { status: "queued", position: 2 };
    });

    await waitFor(() => expect(queueText(view)).toBe("Queued · 1 ahead"));
    expect(space.runShows).toContain("r2");
    expect(space.runShows).not.toContain("r1");
  });

  it("shows the Bot working once the waiting Run starts", async () => {
    const { view, startRun, finishRun } = await mountSingleChat();
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Queued"));
    expect(activityCard(view)).toBeNull();

    startRun("r1");
    await waitFor(() => expect(activityCard(view)?.textContent).toContain("Thinking…"));
    expect(queueText(view)).toBeUndefined();
    expect(composerInput(view).disabled).toBe(false);
    expect(view.queryAllByRole("button", { name: /^Queued/ })).toHaveLength(0);
    expect(composerForm(view).querySelectorAll('[role="status"]')).toHaveLength(0);

    finishRun("r1", reply("m2", "h1", "r1", "Here is the answer."));
    await waitFor(() => expect(activityCard(view)).toBeNull());
    await waitFor(() => expect(view.baseElement.textContent).toContain("Here is the answer."));
    expect(composerInput(view).disabled).toBe(false);
  });

  it("keeps following its own Run when another Run works in the same Chat", async () => {
    const { view, space, emit, startRun } = await mountSingleChat();
    type(view, "first");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Queued"));
    startRun("r1");
    await waitFor(() => expect(activityCard(view)).toBeTruthy());

    space.runs.r9 = { status: "queued", position: 1 };
    emit("neha.run.queued", { chat: "h1", run: "r9", bot: "b1", command: "c9", message: "m9" });
    await drain();
    expect(activityCard(view)).toBeTruthy();

    const showsBefore = space.runShows.length;
    space.runs.r1 = { status: "succeeded" };
    const firstReply = reply("m3", "h1", "r1", "first done");
    space.messages.push(firstReply);
    emit("neha.message.added", {
      chat: "h1",
      message: firstReply.id,
      text: firstReply.text,
      file: null,
      run: "r1",
    });
    await waitFor(() => expect(view.baseElement.textContent).toContain("first done"));
    await waitFor(() => expect(space.runShows.slice(showsBefore)).toContain("r1"));

    emit("neha.run.finished", {
      run: "r9",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await waitFor(() => expect(activityCard(view)).toBeNull());
    expect(queueText(view)).toBeUndefined();
    expect(composerInput(view).disabled).toBe(false);
  });

  it("leaves a File another Run produced out of the Run it follows", async () => {
    const theirs: FileSummary = {
      id: "f9",
      chat: "h1",
      name: "theirs.txt",
      media_type: "text/plain",
      size: 12,
      sha256: "cd".repeat(32),
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "20",
    };
    const mine: FileSummary = {
      id: "f1",
      chat: "h1",
      name: "mine.txt",
      media_type: "text/plain",
      size: 12,
      sha256: "ef".repeat(32),
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "21",
    };

    const { view, space, emit, startRun } = await mountSingleChat((s) => {
      s.files.push(theirs, mine);
    });
    type(view, "first");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Queued"));
    startRun("r1");
    await waitFor(() => expect(activityCard(view)).toBeTruthy());

    space.runs.r9 = { status: "queued", position: 1 };
    emit("neha.run.queued", { chat: "h1", run: "r9", bot: "b1", command: "c9", message: "m9" });
    await drain();
    expect(activityCard(view)).toBeTruthy();

    emit("neha.message.added", {
      chat: "h1",
      message: "m9",
      text: "here is theirs",
      file: "f9",
      run: "r9",
    });
    await drain();
    expect(activityCard(view)?.querySelector("button[aria-expanded]")).toBeNull();
    expect(activityCard(view)?.querySelector("a[download]")).toBeNull();
    expect(activityCard(view)?.textContent ?? "").not.toContain("theirs.txt");

    emit("neha.message.added", {
      chat: "h1",
      message: "m3",
      text: "here is mine",
      file: "f1",
      run: "r1",
    });
    const head = await waitFor(() => {
      const found = activityCard(view)?.querySelector<HTMLButtonElement>("button[aria-expanded]");
      if (!found) throw new Error("no expandable activity header");
      return found;
    });
    fireEvent.click(head);
    await waitFor(() => expect(activityCard(view)?.querySelector("a[download]")).toBeTruthy());
    const cardText = activityCard(view)?.textContent ?? "";
    expect(cardText).toContain("mine.txt");
    expect(cardText).not.toContain("theirs.txt");
  });

  it("sends a second Message while a Run is unfinished so it queues", async () => {
    const { view, space, startRun, finishRun } = await mountSingleChat();
    type(view, "first");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Queued"));
    startRun("r1");
    await waitFor(() => expect(activityCard(view)).toBeTruthy());

    expect(composerInput(view).disabled).toBe(false);
    expect(attachButton(view).disabled).toBe(false);
    type(view, "second");
    submit(view);
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "message_send")).toHaveLength(2),
    );
    expect(space.sent).toHaveLength(2);

    finishRun("r1", reply("m2", "h1", "r1", "the answer"));
    await waitFor(() => expect(view.baseElement.textContent).toContain("the answer"));
    expect(composerInput(view).disabled).toBe(false);
    expect(attachButton(view).disabled).toBe(false);
  });

  it("keeps what the reader wrote while a Run of the Chat works", async () => {
    const { view, emit } = await mountSingleChat((space) => {
      space.messages.push({ ...request("m1", "h1", "r7", "please work"), run: null });
    });
    type(view, "a draft");

    emit("neha.run.started", { chat: "h1", run: "r7", bot: "b1", command: "c7", message: "m7" });
    await waitFor(() => expect(activityCard(view)).toBeTruthy());
    expect(composerInput(view).disabled).toBe(false);
    expect(composerInput(view).value).toBe("a draft");

    emit("neha.run.finished", {
      run: "r7",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await waitFor(() => expect(activityCard(view)).toBeNull());
    expect(composerInput(view).disabled).toBe(false);
    expect(composerInput(view).value).toBe("a draft");
  });

  it("does not move back to queued when the Run started before the answer", async () => {
    const { view, space, startRun } = await mountSingleChat();
    space.holdSends();
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(space.asked).toContain("message_send"));

    startRun("r1");
    await waitFor(() => expect(activityCard(view)).toBeTruthy());

    space.releaseSends();
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();
    expect(activityCard(view)).toBeTruthy();
    expect(queueText(view)).toBeUndefined();
  });

  it("does not revive a Run that finished before its answer", async () => {
    const { view, space, startRun, finishRun } = await mountSingleChat();
    space.holdSends();
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(space.asked).toContain("message_send"));

    startRun("r1");
    finishRun("r1", reply("m2", "h1", "r1", "done already"));
    await drain();
    space.releaseSends();
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();

    expect(queueText(view)).toBeUndefined();
    expect(activityCard(view)).toBeNull();
    await waitFor(() => expect(view.baseElement.textContent).toContain("done already"));
  });

  it("does not revive a Run that finished while its answer was in flight", async () => {
    const { view, space, emit, startRun } = await mountSingleChat();
    space.holdRunShow("r1");
    type(view, "hello");
    submit(view);
    await waitFor(() => expect(space.runShows).toContain("r1"));
    startRun("r1");
    await waitFor(() => expect(activityCard(view)).toBeTruthy());

    space.runs.r1 = { status: "succeeded" };
    emit("neha.run.finished", {
      run: "r1",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    await waitFor(() => expect(activityCard(view)).toBeNull());

    space.runHolds.r1?.release();
    await drain();
    expect(activityCard(view)).toBeNull();
    expect(queueText(view)).toBeUndefined();
    expect(composerInput(view).disabled).toBe(false);
  });

  it("undoes a replacement through the live Chat store without changing or sending the question", async () => {
    const { view, space } = await mountSingleChat((space) => {
      space.messages.push(
        { ...reply("m1", "h1", "r1", "First **line**."), seq: "1" },
        reply("m2", "h1", "r2", "Second line."),
      );
    });
    type(view, "What does this mean?");
    const take = async (id: string) => {
      const msg = view.baseElement.querySelector<HTMLElement>(`[data-message="${id}"]`)!;
      const actionsBtn = within(msg).getByRole("button", { name: "Message actions" });
      flush(() => fireEvent.click(actionsBtn));
      const item = await screen.findByRole("menuitem", { name: "Quote message" });
      flush(() => fireEvent.click(item));
    };
    await take("m1");
    await take("m2");
    expect(view.baseElement.querySelector("[data-quote-open]")?.textContent).toBe("Second line.");
    expect(view.queryByRole("dialog")).toBeNull();
    flush(() => fireEvent.click(view.baseElement.querySelector("[data-quote-undo]")!));
    expect(view.baseElement.querySelector("[data-quote-open]")?.textContent).toBe("First line.");
    flush(() => fireEvent.click(view.baseElement.querySelector("[data-quote-clear]")!));
    expect(view.baseElement.querySelector("[data-composer-quote]")).toBeNull();
    expect(composerInput(view).value).toBe("What does this mean?");
    expect(space.asked).not.toContain("message_send");
  });

  it("reads just the linked passage outside the latest page without consuming the history cursor", async () => {
    const source = {
      ...reply("m1", "h1", "r1", "A bell breaks the silence."),
      seq: "1",
      run: null,
    };
    const followUp: Message = {
      ...source,
      id: "m66",
      seq: "66",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "> A bell breaks the silence.\n\nWhat does this mean?",
      reply_to: source.id,
    };
    const { view, space } = await mountSingleChat((space) => {
      space.messages.push(source);
      for (let i = 2; i <= 65; i++) {
        space.messages.push({ ...source, id: `m${i}`, seq: String(i), text: `Other message ${i}` });
      }
      space.messages.push(followUp, { ...followUp, id: "m67", seq: "67", reply_to: null });
    });

    const root = view.baseElement;
    const m66 = root.querySelector<HTMLElement>('[data-message="m66"]')!;
    const m67 = root.querySelector<HTMLElement>('[data-message="m67"]')!;
    const quote = m66.querySelector<HTMLButtonElement>("[data-quote-sent]")!;
    expect(quote.textContent).toBe(source.text);
    expect(m66.querySelector("p")?.textContent).toBe("What does this mean?");
    expect(m67.querySelector("p")?.textContent).toBe(followUp.text);
    expect(root.querySelector('[data-message="m1"]')).toBeNull();

    flush(() => fireEvent.click(quote));
    await waitFor(() => expect(root.querySelector('[data-quote-source="m1"]')).not.toBeNull());
    expect(space.frames).toContainEqual({ name: "chat_read", args: { chat: "h1", message: "m1" } });
    expect(root.querySelector('[data-message="m2"]')).toBeNull();

    const loadEarlier = within(root).getByRole("button", { name: "Load earlier messages" });
    flush(() => fireEvent.click(loadEarlier));
    await waitFor(() => expect(root.querySelector('[data-message="m2"]')).not.toBeNull());
    expect(space.frames).toContainEqual({
      name: "chat_read",
      args: { chat: "h1", before_seq: "18", limit: 50 },
    });
    expect(root.querySelectorAll('[data-message="m1"]')).toHaveLength(1);
  });

  it("paginates a long Chat with Load earlier and keeps earlier pages across live refreshes", async () => {
    const { view, space, emit } = await mountSingleChat((space) => {
      for (let idx = 1; idx <= 65; idx += 1) {
        space.messages.push({
          id: `m${idx}`,
          chat: "h1",
          author: { kind: idx % 2 === 0 ? "bot" : "user", id: idx % 2 === 0 ? "b1" : "u1" },
          acting: idx % 2 === 0 ? "u1" : null,
          text: `History entry #${idx}`,
          at: "2026-01-01T00:00:00.000Z",
          seq: String(idx),
          run: null,
          file: null,
        });
      }
    });

    expect(view.baseElement.textContent).toContain("History entry #65");
    expect(view.baseElement.textContent).toContain("History entry #16");
    expect(view.baseElement.textContent).not.toContain("History entry #15");
    const loadEarlier = within(view.baseElement).getByRole<HTMLButtonElement>("button", {
      name: "Load earlier messages",
    });

    flush(() => setLocale("zh-CN"));
    expect(loadEarlier.textContent).toBe("加载更早消息");
    flush(() => setLocale("en-US"));

    flush(() => fireEvent.click(loadEarlier));
    await waitFor(() => expect(view.baseElement.querySelector('[data-message="m1"]')).toBeTruthy());
    expect(view.baseElement.textContent).toContain("History entry #15");
    expect(
      within(view.baseElement).queryByRole("button", { name: "Load earlier messages" }),
    ).toBeNull();
    expect(space.frames).toContainEqual({
      name: "chat_read",
      args: { chat: "h1", before_seq: "16", limit: 50 },
    });

    space.messages.push({
      id: "m66",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "Newest live entry #66",
      at: "2026-01-01T00:02:00.000Z",
      seq: "66",
      run: null,
      file: null,
    });
    emit("neha.message.added", {
      chat: "h1",
      message: "m66",
      text: "Newest live entry #66",
      file: null,
      run: null,
    });
    await waitFor(() => expect(view.baseElement.textContent).toContain("Newest live entry #66"));
    expect(view.baseElement.querySelector('[data-message="m1"]')).toBeTruthy();
    expect(
      within(view.baseElement).queryByRole("button", { name: "Load earlier messages" }),
    ).toBeNull();
  });
});
