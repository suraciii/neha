// Direct ChatPage slice tests for File delivery, image lightbox preview,
// single & multi-file upload, upload failure & inline retry, and single-Chat
// cross-Message document sheet folding — backed by `createFakeSpace()` +
// `stubApi({ space })` with zero CSS class selectors.
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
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
import { MAX_FILE_BYTES } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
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

const notes: FileSummary = {
  id: "f1",
  chat: "h1",
  name: "notes.txt",
  media_type: "text/plain",
  size: 5,
  sha256: "ab".repeat(32),
  author: { kind: "user", id: "u1" },
  at: "2026-01-01T00:00:00.000Z",
  seq: "2",
};

function doc(id: string, name: string, mediaType = "application/pdf", size = 2048): FileSummary {
  return {
    ...notes,
    id,
    name,
    media_type: mediaType,
    size,
    author: { kind: "bot", id: "b1" },
    acting: "u1",
  };
}

function botDoc(
  id: string,
  seq: string,
  files: string[],
  overrides: Partial<Message> = {},
): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at: "2026-01-01T00:00:00.000Z",
    seq,
    run: "r1",
    file: files[0] ?? null,
    files,
    ...overrides,
  };
}

async function mountSingleChat(setup?: (space: FakeSpace) => void) {
  const fake = createFakeSpace();
  const { space } = fake;
  setup?.(space);
  stubApi({ space });

  const viewport = stubMatchMedia({ width: 1024, theme: "light" });
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  document.addEventListener("keydown", onKeyDown);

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
    document.removeEventListener("keydown", onKeyDown);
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

  const finishRun = (run: string, reply: Message | null = null) => {
    space.runs[run] = { status: "succeeded" };
    if (reply) {
      space.messages.push(reply);
      emit("neha.message.added", {
        chat: reply.chat,
        message: reply.id,
        text: reply.text,
        file: null,
        run,
      });
    }
    emit("neha.run.finished", {
      run,
      status: "succeeded",
      reply: reply?.id ?? null,
      usage: null,
      error: null,
    });
  };

  return { view, space, fake, runtime, chatState, emit, finishRun };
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

function attachFiles(view: View, files: File[]) {
  const input = composerForm(view).querySelector<HTMLInputElement>('input[type="file"]');
  if (!input) throw new Error("no file input");
  fireEvent.change(input, { target: { files } });
}

function attachmentItems(view: View): HTMLLIElement[] {
  return Array.from(composerForm(view).querySelectorAll<HTMLLIElement>("ul > li"));
}

function type(view: View, text: string) {
  flush(() => fireEvent.input(composerInput(view), { target: { value: text } }));
}

function submit(view: View) {
  fireEvent.submit(composerForm(view));
}

function alertText(view: View): string | undefined {
  return view.baseElement.querySelector('[role="alert"]')?.textContent ?? undefined;
}

function queueText(view: View): string | undefined {
  return composerForm(view).querySelector('[role="status"]')?.textContent ?? undefined;
}

function docSheets(view: View): HTMLElement[] {
  return Array.from(view.baseElement.querySelectorAll<HTMLElement>("[data-doc-group]"));
}

function docRows(view: View): HTMLElement[] {
  return Array.from(
    view.baseElement.querySelectorAll<HTMLElement>("[data-doc-group] [data-source-message]"),
  );
}

function docHead(root: ParentNode): HTMLButtonElement | null {
  return root.querySelector<HTMLButtonElement>("[data-doc-group] button[aria-expanded]");
}

describe("ChatPage Files slice", () => {
  it("shows a File the Bot delivered with its name, size, and download", async () => {
    const { view } = await mountSingleChat((space) => {
      space.files.push({
        ...notes,
        id: "f9",
        name: "report.pdf",
        media_type: "application/pdf",
        size: 2_048_000,
        author: { kind: "bot", id: "b1" },
        acting: "u1",
      });
      space.messages.push({
        id: "m1",
        chat: "h1",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: "Here it is.",
        at: "2026-01-01T00:00:00.000Z",
        seq: "3",
        run: null,
        file: "f9",
      });
    });

    const download = within(view.container).getByRole<HTMLAnchorElement>("link", {
      name: "Download report.pdf",
    });
    expect(download.getAttribute("href")).toBe("/api/files/f9");
    const row = view.container.querySelector<HTMLElement>('[data-file="f9"]')!;
    expect(row.textContent).toContain("report.pdf");
    expect(row.textContent).toContain("2.0 MB");
    const article = view.container.querySelector<HTMLElement>('article[data-message="m1"]')!;
    expect(article.textContent).toContain("Here it is.");
  });

  it("previews a delivered image and opens its original in the Chat", async () => {
    const { view } = await mountSingleChat((space) => {
      space.files.push({
        ...notes,
        id: "f10",
        name: "diagram.png",
        media_type: "image/png",
        size: 2048,
        author: { kind: "bot", id: "b1" },
        acting: "u1",
      });
      space.messages.push({
        id: "m10",
        chat: "h1",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        text: "Here is the diagram.",
        at: "2026-01-01T00:00:00.000Z",
        seq: "3",
        run: null,
        file: "f10",
      });
    });

    const trigger = within(view.container).getByRole<HTMLButtonElement>("button", {
      name: "View image diagram.png",
    });
    const preview = within(trigger).getByRole<HTMLImageElement>("img", { name: "diagram.png" });
    expect(preview.getAttribute("src")).toBe("/api/files/f10?inline=1&thumb=md");

    fireEvent.click(trigger, { detail: 1 });
    const dialog = await waitFor(() => within(view.baseElement).getByRole("dialog"));
    expect(within(dialog).getByRole("img").getAttribute("src")).toBe("/api/files/f10?inline=1");

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(within(view.baseElement).queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("uploads the file before sending the Message, which then shows its card", async () => {
    const { view, space, finishRun } = await mountSingleChat();
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(async () => {
      space.asked.push("upload");
      space.files.push(notes);
      return notes;
    });
    const file = new File(["hello"], "notes.txt", { type: "text/plain" });
    attachFiles(view, [file]);
    await waitFor(() => expect(attachmentItems(view)[0]?.textContent).toContain("5 B"));

    submit(view);
    const download = await waitFor(() =>
      within(view.container).getByRole<HTMLAnchorElement>("link", { name: "Download notes.txt" }),
    );
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    expect(composerInput(view).disabled).toBe(false);
    expect(attachButton(view).disabled).toBe(false);
    finishRun("r1");
    await waitFor(() => expect(queueText(view)).toBeUndefined());
    expect(composerInput(view).disabled).toBe(false);
    expect(attachButton(view).disabled).toBe(false);

    expect(upload).toHaveBeenCalledWith(
      "h1",
      file,
      "notes.txt",
      "text/plain",
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    expect(space.sent).toEqual([{ chat: "h1", text: "", file: "f1", files: ["f1"] }]);
    expect(space.asked.indexOf("upload")).toBeLessThan(space.asked.indexOf("message_send"));
    expect(download.getAttribute("href")).toBe("/api/files/f1");
    const fileRow = view.container.querySelector<HTMLElement>('[data-file="f1"]')!;
    expect(fileRow.textContent).toContain("notes.txt");
    expect(fileRow.textContent).toContain("5 B");
    // A File alone is a Message, without an empty text paragraph.
    const article = view.container.querySelector<HTMLElement>("article[data-message]")!;
    expect(article.querySelector("p")).toBeNull();
    expect(attachmentItems(view)).toHaveLength(0);
  });

  it("uploads several Files in order and sends them together", async () => {
    const { view, space } = await mountSingleChat();
    const uploaded: FileSummary[] = [];
    const upload = vi
      .spyOn(api, "uploadFile")
      .mockImplementation(async (_chat, _file, name, mediaType) => {
        const summary = { ...notes, id: `f-${uploaded.length + 1}`, name, media_type: mediaType };
        uploaded.push(summary);
        space.files.push(summary);
        return summary;
      });
    attachFiles(view, [
      new File(["a"], "a.txt", { type: "text/plain" }),
      new File(["b"], "b.txt", { type: "text/plain" }),
    ]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(2));
    type(view, "both");
    submit(view);

    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "h1",
      text: "both",
      file: "f-1",
      files: ["f-1", "f-2"],
    });
    expect(upload).toHaveBeenCalledTimes(2);
    expect(uploaded.map((file) => file.name)).toEqual(["a.txt", "b.txt"]);
    await waitFor(() => expect(docRows(view)).toHaveLength(2));
    expect(attachmentItems(view)).toHaveLength(0);
  });

  it("does not send when one of several uploads fails and keeps them for retry", async () => {
    const { view, space } = await mountSingleChat();
    let calls = 0;
    vi.spyOn(api, "uploadFile").mockImplementation(async (_chat, _file, name, mediaType) => {
      calls += 1;
      if (calls === 2) throw new ApiError(413, "invalid_argument", "the File is too large");
      return { ...notes, id: "f-1", name, media_type: mediaType };
    });
    attachFiles(view, [
      new File(["a"], "a.txt", { type: "text/plain" }),
      new File(["b"], "b.txt", { type: "text/plain" }),
    ]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(2));
    type(view, "retry");
    submit(view);

    await waitFor(() => expect(alertText(view)).toContain("100 MB"));
    expect(alertText(view)).toContain("b.txt");
    expect(composerForm(view).textContent).toContain("100 MB");
    expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(1);
    expect(space.sent).toEqual([]);
    await waitFor(() => expect(composerInput(view).value).toBe("retry"));
    expect(attachmentItems(view)).toHaveLength(2);
    expect(view.baseElement.textContent).toContain("a.txt");
    expect(view.baseElement.textContent).toContain("b.txt");
  });

  it("keeps several attachments when the Space cannot accept them together", async () => {
    const { view, space } = await mountSingleChat();
    space.messageFilesSupported = false;
    const upload = vi.spyOn(api, "uploadFile");
    attachFiles(view, [
      new File(["a"], "a.txt", { type: "text/plain" }),
      new File(["b"], "b.txt", { type: "text/plain" }),
    ]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(2));
    type(view, "both");
    submit(view);

    await waitFor(() =>
      expect(alertText(view)).toBe(
        "This Space cannot accept several files in one message yet. Update it or send one file at a time.",
      ),
    );
    expect(upload).not.toHaveBeenCalled();
    expect(space.sent).toEqual([]);
    expect(attachmentItems(view)).toHaveLength(2);
    expect(composerInput(view).value).toBe("both");
  });

  it("keeps the Message and says why when the Space refuses the upload", async () => {
    const { view, space } = await mountSingleChat();
    vi.spyOn(api, "uploadFile").mockRejectedValue(
      new ApiError(413, "invalid_argument", "the File is too large"),
    );
    attachFiles(view, [new File(["hello"], "notes.txt", { type: "text/plain" })]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(1));
    type(view, "please summarize");
    submit(view);

    await waitFor(() => expect(alertText(view)).toContain("100 MB"));
    expect(alertText(view)).toContain("notes.txt");
    expect(composerForm(view).textContent).toContain("100 MB");
    expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(1);
    const dismiss = within(composerForm(view)).getByRole<HTMLButtonElement>("button", {
      name: "Dismiss notice",
    });
    flush(() => fireEvent.click(dismiss));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(0),
    );
    await waitFor(() => expect(composerInput(view).value).toBe("please summarize"));
    expect(attachmentItems(view)[0]?.textContent).toContain("notes.txt");
    expect(space.sent).toEqual([]);
  });

  it("rejects an oversized file inline at attach time without adding it to the draft", async () => {
    const { view, space } = await mountSingleChat();
    const upload = vi.spyOn(api, "uploadFile");
    const big = new File(["x"], "big.bin");
    Object.defineProperty(big, "size", { value: MAX_FILE_BYTES + 1 });
    attachFiles(view, [big]);

    await waitFor(() => expect(alertText(view)).toContain("big.bin"));
    expect(alertText(view)).toContain("100 MB");
    expect(attachmentItems(view)).toHaveLength(0);
    expect(composerForm(view).textContent).toContain("big.bin");
    expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(1);
    expect(upload).not.toHaveBeenCalled();
    expect(space.sent).toEqual([]);
  });

  it("names any other upload failure, in the reader's language", async () => {
    const { view, space } = await mountSingleChat();
    vi.spyOn(api, "uploadFile").mockRejectedValue(new ApiError(500, "internal", "boom"));
    attachFiles(view, [new File(["hello"], "notes.txt")]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(1));
    submit(view);

    await waitFor(() => expect(alertText(view)).toBe("The file could not be uploaded. Try again."));
    expect(space.sent).toEqual([]);
    await waitFor(() => expect(attachmentItems(view)[0]?.textContent).toContain("notes.txt"));

    flush(() => setLocale("zh-CN"));
    expect(alertText(view)).toBe("文件上传失败，请重试。");
  });

  it("retries a known upload failure inline with the edited draft and its File", async () => {
    const { view, space } = await mountSingleChat();
    let calls = 0;
    vi.spyOn(api, "uploadFile").mockImplementation(async (_chat, _file, name, mediaType) => {
      calls += 1;
      if (calls === 1) throw new ApiError(500, "internal", "boom");
      return { ...notes, id: "f1", name, media_type: mediaType };
    });
    attachFiles(view, [new File(["hello"], "notes.txt", { type: "text/plain" })]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(1));
    type(view, "first try");
    submit(view);

    await waitFor(() =>
      expect(within(composerForm(view)).getByRole("alert").textContent).toBe(
        "The file could not be uploaded. Try again.",
      ),
    );
    // Only the inline composer failure shows; no duplicate top Banner alert.
    expect(view.baseElement.querySelectorAll('[role="alert"]')).toHaveLength(1);
    await waitFor(() => expect(composerInput(view).value).toBe("first try"));
    expect(attachmentItems(view)[0]?.textContent).toContain("notes.txt");

    type(view, "edited try");
    flush(() => fireEvent.click(within(composerForm(view)).getByRole("button", { name: "Retry" })));
    await waitFor(() =>
      expect(space.sent).toContainEqual({
        chat: "h1",
        text: "edited try",
        file: "f1",
        files: ["f1"],
      }),
    );
    expect(calls).toBe(2);
    expect(space.sent).toHaveLength(1);
    await waitFor(() => expect(within(composerForm(view)).queryByRole("alert")).toBeNull());
    expect(composerInput(view).value).toBe("");
    expect(attachmentItems(view)).toHaveLength(0);
  });

  it("retries the restored draft and File after a known upload failure", async () => {
    const { view, space } = await mountSingleChat();
    let calls = 0;
    vi.spyOn(api, "uploadFile").mockImplementation(async (_chat, _file, name, mediaType) => {
      calls += 1;
      if (calls === 1) throw new ApiError(500, "internal", "boom");
      return { ...notes, id: "f1", name, media_type: mediaType };
    });
    attachFiles(view, [new File(["hello"], "notes.txt", { type: "text/plain" })]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(1));
    type(view, "original");
    submit(view);

    await waitFor(() =>
      expect(within(composerForm(view)).getByRole("alert").textContent).toBe(
        "The file could not be uploaded. Try again.",
      ),
    );
    await waitFor(() => expect(composerInput(view).value).toBe("original"));
    expect(attachmentItems(view)[0]?.textContent).toContain("notes.txt");
    flush(() => fireEvent.click(within(composerForm(view)).getByRole("button", { name: "Retry" })));

    await waitFor(() =>
      expect(space.sent).toContainEqual({
        chat: "h1",
        text: "original",
        file: "f1",
        files: ["f1"],
      }),
    );
    expect(calls).toBe(2);
    expect(space.sent).toHaveLength(1);
  });

  it("does not offer Retry for a new draft after an old upload failure", async () => {
    const { view, space } = await mountSingleChat();
    let refuse!: (reason: unknown) => void;
    vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise<FileSummary>((_resolve, reject) => {
          refuse = reject;
        }),
    );
    attachFiles(view, [new File(["hello"], "notes.txt", { type: "text/plain" })]);
    await waitFor(() => expect(attachmentItems(view)).toHaveLength(1));
    type(view, "first try");
    submit(view);
    await waitFor(() => expect(refuse).toBeTruthy());

    type(view, "new draft");
    refuse(new ApiError(500, "internal", "boom"));
    await waitFor(() => expect(alertText(view)).toBe("The file could not be uploaded. Try again."));

    // The shared Banner names the failure; the new draft has no inline Retry.
    expect(within(composerForm(view)).queryByRole("alert")).toBeNull();
    expect(within(composerForm(view)).queryByRole("button", { name: "Retry" })).toBeNull();
    expect(space.sent).toEqual([]);
    await drain();
    expect(composerInput(view).value).toBe("new draft");
    expect(attachmentItems(view)).toHaveLength(0);
  });

  it("folds consecutive pure-document Messages from one Run into one continuous sheet in the first Message", async () => {
    const files = [
      doc("f1", "西湖晨读 · 学生版.pdf"),
      doc("f2", "西湖晨读 · 教师版.pdf"),
      doc("f3", "西湖晨读 · 听力练习.pdf"),
      doc("f4", "西湖晨读 · 写作自评表.pdf"),
    ];
    const { view } = await mountSingleChat((space) => {
      space.files.push(...files);
      space.messages.push(botDoc("m1", "1", ["f1", "f2"]), botDoc("m2", "2", ["f3", "f4"]));
    });

    await waitFor(() => expect(docRows(view)).toHaveLength(4));
    const first = view.baseElement.querySelector<HTMLElement>('article[data-message="m1"]')!;
    const second = view.baseElement.querySelector<HTMLElement>('article[data-message="m2"]')!;
    expect(docSheets(view)).toHaveLength(1);
    expect(first.querySelectorAll("[data-doc-group]")).toHaveLength(1);
    expect(second.querySelector("[data-doc-group]")).toBeNull();
    expect(first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(second.parentElement?.classList.contains("chat-row--doc-continuation")).toBe(true);

    const head = docHead(first);
    if (!head) throw new Error("no doc group header");
    expect(head.getAttribute("aria-expanded")).toBe("false");
    expect(head.textContent).toContain("西湖晨读");
    expect(head.textContent).toContain("View all 4 files");
    const time = first.parentElement?.querySelector("time");
    if (!time) throw new Error("no message timestamp");
    expect(time.compareDocumentPosition(head) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    const firstRow = first.querySelector<HTMLElement>('[data-file="f1"]');
    if (!firstRow) throw new Error("no first doc row");
    expect(head.compareDocumentPosition(firstRow) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    const rows = docRows(view);
    expect(rows.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4"]);
    expect(rows.map((entry) => entry.dataset.sourceMessage)).toEqual(["m1", "m1", "m2", "m2"]);
    expect(rows.every((entry) => entry.closest("article") === first)).toBe(true);
    expect(rows[2]?.hidden).toBe(true);
    expect(rows[3]?.hidden).toBe(true);

    flush(() => fireEvent.click(head, { detail: 1 }));
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(rows.every((entry) => entry.hidden === false)).toBe(true);
    expect(view.baseElement.querySelector('article[data-message="m1"]')).toBe(first);
    expect(view.baseElement.querySelector('article[data-message="m2"]')).toBe(second);
  });

  it("never truncates a cross-Message group at ten Files", async () => {
    const all = Array.from({ length: 12 }, (_, index) =>
      doc(`f${index + 1}`, `西湖晨读 · 第${index + 1}课.pdf`),
    );
    const { view } = await mountSingleChat((space) => {
      space.files.push(...all);
      space.messages.push(
        botDoc(
          "m1",
          "1",
          all.slice(0, 6).map((file) => file.id),
        ),
        botDoc(
          "m2",
          "2",
          all.slice(6).map((file) => file.id),
        ),
      );
    });
    await waitFor(() => expect(docRows(view)).toHaveLength(12));
    expect(docSheets(view)).toHaveLength(1);
    expect(
      view.baseElement.querySelector('article[data-message="m2"] [data-doc-group]'),
    ).toBeNull();
    const head = docHead(view.baseElement)!;
    expect(head.textContent).toContain("西湖晨读");
    expect(head.textContent).toContain("View all 12 files");
    flush(() => fireEvent.click(head, { detail: 1 }));
    const rows = docRows(view);
    expect(rows).toHaveLength(12);
    expect(rows.every((entry) => entry.hidden === false)).toBe(true);
    expect(rows.map((entry) => entry.dataset.sourceMessage)).toEqual([
      ...Array.from({ length: 6 }, () => "m1"),
      ...Array.from({ length: 6 }, () => "m2"),
    ]);
  });

  it("keeps Messages with text, another Run, or a User author out of a cross-Message group", async () => {
    const { view } = await mountSingleChat((space) => {
      space.files.push(
        doc("f1", "a.pdf"),
        doc("f2", "b.pdf"),
        doc("f3", "c.pdf"),
        doc("f4", "d.pdf"),
      );
      space.messages.push(
        botDoc("m1", "1", ["f1", "f2"]),
        botDoc("m2", "2", ["f3", "f4"], { text: "说明" }),
      );
    });
    await waitFor(() => expect(docRows(view)).toHaveLength(4));
    expect(docHead(view.baseElement)).toBeNull();
    const first = view.baseElement.querySelector<HTMLElement>('article[data-message="m1"]')!;
    const second = view.baseElement.querySelector<HTMLElement>('article[data-message="m2"]')!;
    expect(first.querySelectorAll("[data-doc-group]")).toHaveLength(1);
    expect(second.querySelectorAll("[data-doc-group]")).toHaveLength(1);
    expect(view.baseElement.textContent).toContain("说明");
    expect(view.baseElement.querySelectorAll("article[data-message]")).toHaveLength(2);
  });

  it("keeps a cross-Message document group's open state, rows, and focus across a live refresh", async () => {
    const { view, space } = await mountSingleChat((space) => {
      space.files.push(
        doc("f1", "西湖晨读 · 学生版.pdf"),
        doc("f2", "西湖晨读 · 教师版.pdf"),
        doc("f3", "西湖晨读 · 听力练习.pdf"),
        doc("f4", "西湖晨读 · 写作自评表.pdf"),
        doc("f5", "西湖晨读 · 课堂流程.pdf"),
      );
      space.messages.push(botDoc("m1", "1", ["f1", "f2"]), botDoc("m2", "2", ["f3"]));
    });
    await waitFor(() => expect(docRows(view)).toHaveLength(3));
    expect(docHead(view.baseElement)).toBeNull();
    expect(docSheets(view)).toHaveLength(1);

    const appendDoc = (id: string, seq: string, fileIds: string[]) => {
      space.messages.push(botDoc(id, seq, fileIds));
      space.handlers?.onEvent?.({
        seq,
        kind: "neha.message.added",
        version: 1,
        at: "2026-01-01T00:00:01.000Z",
        author: { kind: "bot", id: "b1" },
        data: { chat: "h1", message: id, text: "", file: fileIds[0] ?? null, run: "r1" },
      } as unknown as RecordEvent);
    };

    appendDoc("m3", "3", ["f4"]);
    await waitFor(() => expect(docRows(view)).toHaveLength(4));
    const head = docHead(view.baseElement)!;
    const rows = docRows(view);
    expect(rows[2]?.hidden).toBe(true);
    expect(rows[3]?.hidden).toBe(true);
    flush(() => fireEvent.click(head, { detail: 1 }));
    head.focus();
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(document.activeElement).toBe(head);

    appendDoc("m4", "4", ["f5"]);
    await waitFor(() => expect(docRows(view)).toHaveLength(5));
    const afterHead = docHead(view.baseElement)!;
    expect(afterHead).toBe(head);
    expect(afterHead.getAttribute("aria-expanded")).toBe("true");
    expect(document.activeElement).toBe(head);
    const afterRows = docRows(view);
    expect(afterRows.map((entry) => entry.dataset.file)).toEqual(["f1", "f2", "f3", "f4", "f5"]);
    expect(afterRows.map((entry) => entry.dataset.sourceMessage)).toEqual([
      "m1",
      "m1",
      "m2",
      "m3",
      "m4",
    ]);
    expect(afterRows[0]).toBe(rows[0]);
    expect(afterRows[1]).toBe(rows[1]);
    expect(afterRows[2]).toBe(rows[2]);
    expect(afterRows[3]).toBe(rows[3]);
    expect(afterRows.every((entry) => entry.hidden === false)).toBe(true);
    expect(docSheets(view)).toHaveLength(1);
    for (const id of ["m2", "m3", "m4"]) {
      const article = view.baseElement.querySelector<HTMLElement>(`article[data-message="${id}"]`)!;
      expect(article.querySelector("[data-doc-group]")).toBeNull();
      expect(article.parentElement?.classList.contains("chat-row--doc-continuation")).toBe(true);
    }
  });

  it("moves a manually expanded group's state when loading an earlier page extends it backward", async () => {
    const docs = Array.from({ length: 8 }, (_, index) =>
      doc(`f${index + 1}`, `西湖晨读 · 第${index + 1}课.pdf`),
    );
    const { view } = await mountSingleChat((space) => {
      space.files.push(...docs);
      space.messages.push(
        botDoc("m1", "1", ["f1", "f2"]),
        botDoc("m2", "2", ["f3", "f4"]),
        botDoc("m3", "3", ["f5", "f6"]),
        botDoc("m4", "4", ["f7", "f8"]),
      );
      for (let index = 5; index <= 52; index += 1) {
        space.messages.push(
          botDoc(`m${index}`, String(index), [], { text: `filler ${index}`, run: null }),
        );
      }
    });
    await waitFor(() => expect(docRows(view)).toHaveLength(4));
    const beforeSheet = docSheets(view)[0]!;
    expect(beforeSheet.dataset.docGroup).toBe("doc:h1:m3:f5");
    const beforeHead = docHead(view.baseElement)!;
    expect(beforeHead.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(beforeHead, { detail: 1 }));
    expect(beforeHead.getAttribute("aria-expanded")).toBe("true");
    expect(docRows(view).every((entry) => entry.hidden === false)).toBe(true);

    const loadEarlier = within(view.baseElement).getByRole<HTMLButtonElement>("button", {
      name: "Load earlier messages",
    });
    flush(() => fireEvent.click(loadEarlier));
    await waitFor(() => expect(docRows(view)).toHaveLength(8));
    expect(docSheets(view)).toHaveLength(1);
    const sheet = docSheets(view)[0]!;
    expect(sheet.dataset.docGroup).toBe("doc:h1:m1:f1");
    expect(sheet.closest("article")?.getAttribute("data-message")).toBe("m1");
    const afterHead = docHead(view.baseElement)!;
    expect(afterHead.getAttribute("aria-expanded")).toBe("true");
    expect(afterHead.textContent).toContain("Collapse");
    const afterRows = docRows(view);
    expect(afterRows.map((entry) => entry.dataset.file)).toEqual([
      "f1",
      "f2",
      "f3",
      "f4",
      "f5",
      "f6",
      "f7",
      "f8",
    ]);
    expect(afterRows.map((entry) => entry.dataset.sourceMessage)).toEqual([
      "m1",
      "m1",
      "m2",
      "m2",
      "m3",
      "m3",
      "m4",
      "m4",
    ]);
    expect(afterRows.every((entry) => entry.hidden === false)).toBe(true);
    for (const id of ["m2", "m3", "m4"]) {
      const article = view.baseElement.querySelector<HTMLElement>(`article[data-message="${id}"]`)!;
      expect(article.querySelector("[data-doc-group]")).toBeNull();
      expect(article.parentElement?.classList.contains("chat-row--doc-continuation")).toBe(true);
    }
    expect(view.baseElement.querySelectorAll("article[data-message]")).toHaveLength(52);
  });
});
