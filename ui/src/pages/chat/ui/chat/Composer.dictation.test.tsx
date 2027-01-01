import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Account as AccountType,
  Bot,
  Commands,
  Group,
  Model,
  Provider,
  User,
} from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { stubMatchMedia } from "@/test/browserEnv";
import Composer from "./Composer";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";
import { createChatStatus } from "./status";
import { createComposer } from "./useComposer";

const recorderMocks = vi.hoisted(() => ({
  create: vi.fn(),
  instances: [] as Array<{
    start: ReturnType<typeof vi.fn>;
    stop: ReturnType<typeof vi.fn>;
    cancel: ReturnType<typeof vi.fn>;
    dispose: ReturnType<typeof vi.fn>;
  }>,
}));

vi.mock("@/shared/dictation/recorder", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/dictation/recorder")>();
  return {
    ...actual,
    createDictationRecorder: (options: unknown) => recorderMocks.create(options),
  };
});

class FakeWebSocket {
  static instances: FakeWebSocket[] = [];
  readyState = 0;
  binaryType = "";
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  sent: Array<string | ArrayBuffer> = [];
  closeCalls = 0;

  constructor(readonly url: string) {
    FakeWebSocket.instances.push(this);
  }

  send(data: string | ArrayBuffer): void {
    this.sent.push(data);
  }

  close(): void {
    this.closeCalls += 1;
    this.readyState = 3;
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  message(frame: unknown): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }

  jsonFrames(): Array<Record<string, unknown>> {
    return this.sent
      .filter((entry): entry is string => typeof entry === "string")
      .map((entry) => JSON.parse(entry) as Record<string, unknown>);
  }
}

const account = {
  id: "u1",
  display_name: "Mira",
  is_admin: true,
  role: "owner",
} as unknown as AccountType;

const baseBot = {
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
  usage: {},
  skills: [],
  mcps: [],
} as unknown as Bot;

interface FakeRecorder {
  start: ReturnType<typeof vi.fn>;
  stop: ReturnType<typeof vi.fn>;
  cancel: ReturnType<typeof vi.fn>;
  dispose: ReturnType<typeof vi.fn>;
}

function installRecorder(overrides: Partial<FakeRecorder> = {}): FakeRecorder {
  const recorder: FakeRecorder = {
    start: vi.fn(async () => {}),
    stop: vi.fn(async () => ({
      blob: new Blob(["take"], { type: "audio/webm" }),
      durationMs: 1200,
      mimeType: "audio/webm",
      silent: false,
    })),
    cancel: vi.fn(async () => {}),
    dispose: vi.fn(),
    ...overrides,
  };
  recorderMocks.instances.push(recorder);
  recorderMocks.create.mockReturnValue(recorder);
  return recorder;
}

function mount(
  options: {
    draft?: string;
    voiceSupported?: boolean;
    commands?: Commands;
    onOpenModelsSettings?: (() => void) | undefined;
    onOpenPersonalModelsSettings?: (() => void) | undefined;
    config?: {
      available: boolean;
      auto: unknown;
      models: unknown[];
    };
  } = {},
) {
  const [draft, setDraft] = createSignal(options.draft ?? "");
  const [bot, setBot] = createSignal<Bot | null>(baseBot);
  const [retiring, setRetiring] = createSignal(false);
  const edits = { count: 0 };
  const onOpenModelsSettings =
    "onOpenModelsSettings" in options ? options.onOpenModelsSettings : vi.fn();
  const onOpenPersonalModelsSettings = options.onOpenPersonalModelsSettings ?? vi.fn();
  const commands =
    options.commands ??
    ({
      supportsVoiceInput: () => options.voiceSupported ?? true,
      command: vi.fn(async () => ({})),
    } as unknown as Commands);
  const models: Model[] = [];
  const providers: Provider[] = [];
  const users: User[] = [];
  let composerEl: HTMLTextAreaElement | undefined;
  const view = render(() => {
    const identity = createChatIdentity({
      account,
      bot: bot(),
      chat: null,
      group: null,
      bots: [],
      users: [],
    });
    const status = createChatStatus(
      {
        account,
        group: null,
        bot: bot(),
        chat: null,
        approvals: [],
        credentials: [],
        questions: {},
        status: "idle",
        queue: null,
        waiting: null,
        waitingRun: null,
      } as Parameters<typeof createChatStatus>[0],
      identity,
    );
    const composer = createComposer(
      {
        group: null,
        bot: bot(),
        submitting: false,
        get draft() {
          return draft();
        },
        get edits() {
          return edits.count;
        },
        get retiring() {
          return retiring();
        },
        onDraft: setDraft,
        onEdit: (text: string) => {
          edits.count += 1;
          setDraft(text);
        },
        onSend: async () => "sent" as const,
        messages: [],
      },
      identity,
      () => {},
    );
    const flat = {
      account,
      get bot() {
        return bot();
      },
      chat: null,
      group: null as Group | null,
      models,
      providers,
      vendors: [],
      groups: [],
      submitting: false,
      get draft() {
        return draft();
      },
      mobile: false,
      busy: false,
      canStop: false,
      inFlightMode: "steer",
      error: null,
      onRefreshConversation: undefined,
      onBotModel: undefined,
      onOpenModelsSettings,
      onOpenPersonalModelsSettings,
      commands,
      get retiring() {
        return retiring();
      },
    };
    return (
      <ChatViewProvider value={chatPortsFromFlat(flat)}>
        <Composer
          identity={identity}
          status={status}
          composer={composer}
          submitting={false}
          allowPersonalProviders={true}
        />
      </ChatViewProvider>
    );
  });
  composerEl = view.container.querySelector<HTMLTextAreaElement>(".composer__input") ?? undefined;
  return {
    view,
    container: view.container,
    setDraft,
    draft,
    setBot,
    setRetiring,
    onOpenModelsSettings,
    onOpenPersonalModelsSettings,
    composerEl,
  };
}

function query<T extends Element>(container: HTMLElement, selector: string): T | null {
  return container.querySelector<T>(selector);
}

function need<T extends Element>(container: HTMLElement, selector: string): T {
  const found = query<T>(container, selector);
  if (!found) throw new Error(`no ${selector} in the composer`);
  return found;
}

function touchEvent(target: EventTarget, type: string, clientY: number, pointerType = "touch") {
  const event = new Event(type, { bubbles: true, cancelable: true });
  for (const [name, value] of Object.entries({
    pointerType,
    pointerId: 7,
    clientX: 10,
    clientY,
    button: 0,
  })) {
    Object.defineProperty(event, name, { value });
  }
  target.dispatchEvent(event);
  return event;
}

async function startRecording(container: HTMLElement) {
  const mic = need<HTMLButtonElement>(container, ".composer__mic");
  flush(() => fireEvent.click(mic));
  await waitFor(() => expect(query(container, ".composer__dictation-done")).not.toBeNull());
}

beforeEach(() => {
  localStorage.clear();
  recorderMocks.create.mockReset();
  recorderMocks.instances = [];
  FakeWebSocket.instances = [];
  // Existing tests cover the HTTP fallback; the streaming test installs a
  // fake WebSocket over this default.
  vi.stubGlobal("WebSocket", undefined);
  const auto = {
    provider_id: "p1",
    provider_name: "OpenAI",
    provider_scope: "space" as const,
    model_id: "m1",
    model: "gpt-4o-transcribe",
    display_name: "GPT-4o Transcribe",
  };
  vi.spyOn(api, "voiceConfig").mockResolvedValue({
    available: true,
    auto,
    models: [auto],
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  localStorage.clear();
});

describe("the composer's voice dictation", () => {
  it("hides the microphone for an older Space or a Space without voice input", () => {
    const legacy = mount({ commands: { command: vi.fn() } as unknown as Commands });
    expect(query(legacy.container, ".composer__mic")).toBeNull();
    legacy.view.unmount();

    const unsupported = mount({ voiceSupported: false });
    expect(query(unsupported.container, ".composer__mic")).toBeNull();
    unsupported.view.unmount();

    const supported = mount();
    expect(need(supported.container, ".composer__mic").getAttribute("aria-label")).toBe(
      t("chatActions.dictation.start"),
    );
  });

  it("shows the recording strip, timer, and done control, then inserts at the caret", async () => {
    const transcribe = vi.spyOn(api, "transcribeAudio").mockResolvedValue({
      raw_text: "there ",
      text: "there ",
    });
    installRecorder();
    const screen = mount({ draft: "Hello world" });
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => {
      fireEvent.focus(input);
      input.setSelectionRange(6, 6);
    });

    await startRecording(screen.container);
    const strip = need(screen.container, ".composer__dictation");
    expect(strip.querySelector(".composer__dictation-cancel")).toBeTruthy();
    expect(strip.querySelector(".composer__dictation-bar")).toBeTruthy();
    expect(strip.querySelector(".composer__dictation-time")?.textContent).toBe("0:00");
    expect(strip.querySelector(".composer__dictation-done")).toBeTruthy();
    expect(strip.querySelector(".composer__dictation-label")?.textContent).toBe(
      t("chatActions.dictation.recording"),
    );
    expect(need(screen.container, ".composer__dictation-hint").textContent).toBe(
      t("chatActions.dictation.draftOnly"),
    );
    expect(screen.container.querySelector(".composer__voice")).toBeNull();
    expect(query(screen.container, ".composer__mic")).toBeNull();
    expect(query(screen.container, ".composer__input")).toBeNull();

    const done = need<HTMLButtonElement>(screen.container, ".composer__dictation-done");
    flush(() => fireEvent.click(done));
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe(
        "Hello there world",
      ),
    );
    const restored = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    await waitFor(() => expect(document.activeElement).toBe(restored));
    expect(restored.selectionStart).toBe("Hello there ".length);
    const [, options] = transcribe.mock.calls[0] ?? [];
    expect(options).toMatchObject({
      polish: true,
      durationMs: 1200,
      provider: "p1",
      model: "m1",
      chat: "h1",
    });
  });

  it("drops the phone multiline sheet while dictation replaces the draft field", async () => {
    stubMatchMedia({ width: 390, queries: { "(max-width: 560px)": true } });
    installRecorder();
    const screen = mount({ draft: "First line\nSecond line" });
    const form = screen.composerEl?.closest("form");
    if (!form) throw new Error("no composer form");
    await waitFor(() => expect(form.classList.contains("composer--multiline")).toBe(true));

    // A draft on the A5 phone moves dictation into the `+` tools menu.
    flush(() => fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__attach")));
    const dictation = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-composer-tool="dictation"]');
      if (!found) throw new Error("no dictation tool");
      return found;
    });
    flush(() => fireEvent.click(dictation));
    await waitFor(() =>
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull(),
    );
    expect(form.classList.contains("composer--multiline")).toBe(false);

    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-cancel")),
    );
    await waitFor(() => expect(query(screen.container, ".composer__input")).not.toBeNull());
    await waitFor(() => expect(form.classList.contains("composer--multiline")).toBe(true));
  });

  it("offers a one-shot Restore original for polished text and clears it on edits", async () => {
    vi.spyOn(api, "transcribeAudio")
      .mockResolvedValueOnce({ raw_text: "um hello", text: "Hello." })
      .mockResolvedValueOnce({ raw_text: "um hello", text: "Hello." });
    installRecorder();
    const screen = mount();
    await startRecording(screen.container);
    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-done")),
    );
    await waitFor(() => expect(query(screen.container, ".composer__restore")).not.toBeNull());
    expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe("Hello.");
    expect(screen.container.textContent).toContain(t("chatActions.dictation.polished"));

    flush(() => fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__restore")));
    await waitFor(() =>
      expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe(
        "um hello",
      ),
    );
    expect(query(screen.container, ".composer__restore")).toBeNull();

    // Cmd/Ctrl+Z restores the raw transcript as well.
    flush(() => screen.setDraft(""));
    recorderMocks.create.mockReset();
    installRecorder();
    await startRecording(screen.container);
    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-done")),
    );
    await waitFor(() => expect(query(screen.container, ".composer__restore")).not.toBeNull());
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    const undo = new KeyboardEvent("keydown", {
      key: "z",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    flush(() => input.dispatchEvent(undo));
    expect(undo.defaultPrevented).toBe(true);
    await waitFor(() => expect(input.value).toBe("um hello"));

    // A manual edit clears the one-shot offer instead of restoring over it.
    flush(() => screen.setDraft(""));
    recorderMocks.create.mockReset();
    installRecorder();
    vi.mocked(api.transcribeAudio).mockResolvedValue({ raw_text: "raw", text: "Polished" });
    await startRecording(screen.container);
    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-done")),
    );
    await waitFor(() => expect(query(screen.container, ".composer__restore")).not.toBeNull());
    const edited = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    flush(() => fireEvent.input(edited, { target: { value: "Polished and more" } }));
    await waitFor(() => expect(query(screen.container, ".composer__restore")).toBeNull());
    expect(edited.value).toBe("Polished and more");
  });

  it("keeps the recording for Retry after an upstream failure without recording again", async () => {
    vi.spyOn(api, "transcribeAudio")
      .mockRejectedValueOnce(new ApiError(500, "unavailable", "upstream failed"))
      .mockResolvedValueOnce({ raw_text: "done", text: "done" });
    installRecorder();
    const screen = mount();
    await startRecording(screen.container);
    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-done")),
    );
    await waitFor(() => expect(query(screen.container, ".composer__failure")).not.toBeNull());
    expect(screen.container.querySelector(".composer__failure")?.textContent).toContain(
      t("chatActions.dictation.failed.upstream"),
    );
    const retry = need<HTMLButtonElement>(screen.container, ".composer__retry");
    expect(recorderMocks.create).toHaveBeenCalledTimes(1);
    const blob = vi.mocked(api.transcribeAudio).mock.calls[0]?.[0];
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe("done"),
    );
    expect(api.transcribeAudio).toHaveBeenCalledTimes(2);
    expect(vi.mocked(api.transcribeAudio).mock.calls[1]?.[0]).toBe(blob);
    expect(recorderMocks.create).toHaveBeenCalledTimes(1);
    expect(query(screen.container, ".composer__failure")).toBeNull();
  });

  it("shows a calm no-model notice with the Model settings shortcut and never opens a microphone", async () => {
    vi.mocked(api.voiceConfig).mockResolvedValue({
      available: false,
      auto: null,
      models: [],
    });
    const onOpenModelsSettings = vi.fn();
    const transcribe = vi.spyOn(api, "transcribeAudio");
    const screen = mount({ onOpenModelsSettings });
    flush(() => fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__mic")));
    await waitFor(() => expect(query(screen.container, ".composer__status")).not.toBeNull());
    expect(screen.container.querySelector(".composer__status")?.textContent).toContain(
      t("chatActions.dictation.noModel"),
    );
    expect(query(screen.container, ".composer__failure")).toBeNull();
    expect(recorderMocks.create).not.toHaveBeenCalled();
    expect(transcribe).not.toHaveBeenCalled();
    const shortcut = need<HTMLButtonElement>(screen.container, ".composer__switch-model");
    expect(shortcut.textContent).toBe(t("chatActions.dictation.openModels"));
    flush(() => fireEvent.click(shortcut));
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
  });

  it("keeps the no-model notice through a held shortcut release and still opens Model settings", async () => {
    vi.mocked(api.voiceConfig).mockResolvedValue({
      available: false,
      auto: null,
      models: [],
    });
    const onOpenModelsSettings = vi.fn();
    const transcribe = vi.spyOn(api, "transcribeAudio");
    const screen = mount({ onOpenModelsSettings });
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    flush(() =>
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          metaKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    expect(await screen.view.findByText(t("chatActions.dictation.noModel"))).toBeTruthy();
    expect(recorderMocks.create).not.toHaveBeenCalled();

    // Releasing the held key must not cancel the failure notice away.
    flush(() => fireEvent.keyUp(window, { key: "d", metaKey: true }));
    await Promise.resolve();
    expect(screen.view.getByText(t("chatActions.dictation.noModel"))).toBeTruthy();
    const shortcut = screen.view.getByRole<HTMLButtonElement>("button", {
      name: t("chatActions.dictation.openModels"),
    });
    expect(shortcut.textContent).toBe(t("chatActions.dictation.openModels"));
    flush(() => fireEvent.click(shortcut));
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
    expect(transcribe).not.toHaveBeenCalled();
  });

  it("keeps the permission notice through a held shortcut release", async () => {
    installRecorder({
      start: vi.fn(async () => {
        throw Object.assign(new Error("denied"), {
          name: "NotAllowedError",
          kind: "permission",
        });
      }),
    });
    const screen = mount();
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    flush(() =>
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          ctrlKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    expect(await screen.view.findByText(t("chatActions.dictation.permission"))).toBeTruthy();
    expect(query(screen.container, ".composer__dictation")).toBeNull();

    flush(() => fireEvent.keyUp(window, { key: "d", ctrlKey: true }));
    await Promise.resolve();
    expect(screen.view.getByText(t("chatActions.dictation.permission"))).toBeTruthy();
  });

  it("falls back to the Personal Models shortcut when only that callback is supplied", async () => {
    vi.mocked(api.voiceConfig).mockResolvedValue({
      available: false,
      auto: null,
      models: [],
    });
    const onOpenPersonalModelsSettings = vi.fn();
    const screen = mount({
      onOpenModelsSettings: undefined,
      onOpenPersonalModelsSettings,
    });
    flush(() => fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__mic")));
    await waitFor(() => expect(query(screen.container, ".composer__switch-model")).not.toBeNull());
    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__switch-model")),
    );
    expect(onOpenPersonalModelsSettings).toHaveBeenCalledTimes(1);
  });

  it("holds Ctrl/Cmd+D on an empty draft to record and releases to transcribe", async () => {
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockResolvedValue({ raw_text: "held", text: "held" });
    installRecorder();
    const screen = mount();
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    const shortcut = new KeyboardEvent("keydown", {
      key: "d",
      metaKey: true,
      bubbles: true,
      cancelable: true,
    });
    const repeated = new KeyboardEvent("keydown", {
      key: "d",
      metaKey: true,
      repeat: true,
      bubbles: true,
      cancelable: true,
    });
    flush(() => {
      input.dispatchEvent(shortcut);
      // A held key repeats before the textarea unmounts; it must not restart.
      input.dispatchEvent(repeated);
    });
    expect(shortcut.defaultPrevented).toBe(true);
    expect(repeated.defaultPrevented).toBe(true);
    await waitFor(() => expect(query(screen.container, ".composer__dictation")).not.toBeNull());
    await waitFor(() =>
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull(),
    );
    expect(recorderMocks.create).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.keyUp(window, { key: "d", metaKey: true }));
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe("held"),
    );
    expect(recorderMocks.instances[0]?.stop).toHaveBeenCalledTimes(1);
  });

  it("prevents browser bookmark repeats after the held shortcut unmounts the textarea", async () => {
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockResolvedValue({ raw_text: "held", text: "held" });
    installRecorder();
    const screen = mount();
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    flush(() =>
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          metaKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    await waitFor(() =>
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull(),
    );
    expect(query(screen.container, ".composer__input")).toBeNull();

    const repeats = Array.from({ length: 3 }, () => {
      const event = new KeyboardEvent("keydown", {
        key: "d",
        metaKey: true,
        repeat: true,
        bubbles: true,
        cancelable: true,
      });
      flush(() => window.dispatchEvent(event));
      return event;
    });
    expect(repeats.every((event) => event.defaultPrevented)).toBe(true);
    expect(recorderMocks.instances[0]?.cancel).not.toHaveBeenCalled();
    expect(recorderMocks.instances[0]?.stop).not.toHaveBeenCalled();

    flush(() => fireEvent.keyUp(window, { key: "d", metaKey: true }));
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe("held"),
    );
  });

  it("finishes and submits a held recording on blur when valid speech was heard", async () => {
    vi.stubGlobal("WebSocket", FakeWebSocket);
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockResolvedValue({ raw_text: "live words", text: "Live words." });
    installRecorder();
    const screen = mount();
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    flush(() =>
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          metaKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    await waitFor(() =>
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull(),
    );
    const socket = FakeWebSocket.instances[0];
    if (!socket) throw new Error("no streaming socket");
    socket.open();
    socket.message({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    socket.message({ type: "partial", text: "live words" });
    await screen.view.findByText("live words");

    window.dispatchEvent(new Event("blur"));
    await waitFor(() => expect(recorderMocks.instances[0]?.stop).toHaveBeenCalledTimes(1));
    expect(recorderMocks.instances[0]?.cancel).not.toHaveBeenCalled();
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe(
        "Live words.",
      ),
    );
  });

  it("ends Cmd+D hold-to-talk when Meta is released without keyup(d) on macOS", async () => {
    const transcribe = vi
      .spyOn(api, "transcribeAudio")
      .mockResolvedValue({ raw_text: "mac hold", text: "mac hold" });
    installRecorder();
    const screen = mount();
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    flush(() =>
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          metaKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    await waitFor(() =>
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull(),
    );

    // On macOS, releasing Command swallows keyup("d") and only fires keyup("Meta").
    flush(() => fireEvent.keyUp(window, { key: "Meta" }));
    await waitFor(() => expect(transcribe).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(need<HTMLTextAreaElement>(screen.container, ".composer__input").value).toBe(
        "mac hold",
      ),
    );
    expect(recorderMocks.instances[0]?.stop).toHaveBeenCalledTimes(1);
  });

  it("ignores the shortcut with a non-empty draft or extra modifiers, and cancels a quick release while starting", async () => {
    installRecorder();
    const nonEmpty = mount({ draft: "Already here" });
    const prefilled = need<HTMLTextAreaElement>(nonEmpty.container, ".composer__input");
    prefilled.focus();
    flush(() =>
      prefilled.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          ctrlKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    await Promise.resolve();
    expect(recorderMocks.create).not.toHaveBeenCalled();
    expect(query(nonEmpty.container, ".composer__dictation")).toBeNull();
    nonEmpty.view.unmount();

    const screen = mount();
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    flush(() => {
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          metaKey: true,
          shiftKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "b",
          metaKey: true,
          bubbles: true,
          cancelable: true,
        }),
      );
    });
    await Promise.resolve();
    expect(recorderMocks.create).not.toHaveBeenCalled();

    // Releasing before the recording starts cancels instead of leaving a take.
    flush(() =>
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          ctrlKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    flush(() =>
      window.dispatchEvent(new KeyboardEvent("keyup", { key: "d", ctrlKey: true, bubbles: true })),
    );
    await waitFor(() => expect(query(screen.container, ".composer__dictation")).toBeNull());
    await Promise.resolve();
    expect(recorderMocks.create).not.toHaveBeenCalled();
  });

  it("ends a held shortcut on window blur and leaves no recording behind", async () => {
    const transcribe = vi.spyOn(api, "transcribeAudio");
    installRecorder();
    const screen = mount();
    const input = need<HTMLTextAreaElement>(screen.container, ".composer__input");
    input.focus();
    flush(() =>
      input.dispatchEvent(
        new KeyboardEvent("keydown", {
          key: "d",
          metaKey: true,
          bubbles: true,
          cancelable: true,
        }),
      ),
    );
    await waitFor(() =>
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull(),
    );
    expect(recorderMocks.create).toHaveBeenCalledTimes(1);

    window.dispatchEvent(new Event("blur"));
    await waitFor(() => expect(recorderMocks.instances[0]?.cancel).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(query(screen.container, ".composer__dictation")).toBeNull());
    expect(recorderMocks.instances[0]?.stop).not.toHaveBeenCalled();

    // The later key release is quiet: nothing transcribes or restarts.
    flush(() => fireEvent.keyUp(window, { key: "d", metaKey: true }));
    await Promise.resolve();
    expect(transcribe).not.toHaveBeenCalled();
    expect(recorderMocks.create).toHaveBeenCalledTimes(1);
  });

  it("cancels on the desktop hidden event, visibility change, chat switch, and unmount", async () => {
    installRecorder();
    const screen = mount();
    await startRecording(screen.container);
    window.dispatchEvent(new Event("neha:window-hidden"));
    await waitFor(() => expect(recorderMocks.instances[0]?.cancel).toHaveBeenCalledTimes(1));
    expect(query(screen.container, ".composer__dictation")).toBeNull();

    recorderMocks.create.mockReset();
    installRecorder();
    await startRecording(screen.container);
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    try {
      document.dispatchEvent(new Event("visibilitychange"));
      await waitFor(() => expect(recorderMocks.instances[1]?.cancel).toHaveBeenCalledTimes(1));
    } finally {
      Object.defineProperty(document, "hidden", { configurable: true, value: false });
    }
    expect(query(screen.container, ".composer__dictation")).toBeNull();

    recorderMocks.create.mockReset();
    installRecorder();
    await startRecording(screen.container);
    screen.setBot({ ...baseBot, id: "b2", name: "Other" });
    await waitFor(() => expect(recorderMocks.instances[2]?.cancel).toHaveBeenCalledTimes(1));
    expect(query(screen.container, ".composer__dictation")).toBeNull();

    recorderMocks.create.mockReset();
    installRecorder();
    await startRecording(screen.container);
    screen.view.unmount();
    expect(recorderMocks.instances[3]?.dispose).toHaveBeenCalledTimes(1);
  });

  it("uses touch press gestures: tap keeps recording, slide cancels, lock keeps, hold stops", async () => {
    vi.useFakeTimers();
    try {
      const transcribe = vi
        .spyOn(api, "transcribeAudio")
        .mockResolvedValue({ raw_text: "held", text: "held" });
      installRecorder();
      const screen = mount();
      const mic = need<HTMLButtonElement>(screen.container, ".composer__mic");

      // A quick tap leaves recording on for long dictation.
      flush(() => touchEvent(mic, "pointerdown", 100));
      await vi.advanceTimersByTimeAsync(0);
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull();
      flush(() => touchEvent(window, "pointerup", 100));
      await vi.advanceTimersByTimeAsync(0);
      expect(recorderMocks.instances[0]?.stop).not.toHaveBeenCalled();
      expect(query(screen.container, ".composer__dictation")).not.toBeNull();
      flush(() =>
        fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-cancel")),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(query(screen.container, ".composer__dictation")).toBeNull();

      // Sliding up into the cancel zone releases by cancelling.
      recorderMocks.create.mockReset();
      installRecorder();
      const micAgain = need<HTMLButtonElement>(screen.container, ".composer__mic");
      flush(() => touchEvent(micAgain, "pointerdown", 100));
      await vi.advanceTimersByTimeAsync(0);
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull();
      flush(() => touchEvent(window, "pointermove", 40));
      expect(screen.container.textContent).toContain(t("chatActions.dictation.releaseCancel"));
      flush(() => touchEvent(window, "pointerup", 40));
      await vi.advanceTimersByTimeAsync(0);
      expect(recorderMocks.instances[1]?.cancel).toHaveBeenCalledTimes(1);
      expect(query(screen.container, ".composer__dictation")).toBeNull();

      // Sliding further locks the recording across release.
      recorderMocks.create.mockReset();
      installRecorder();
      const micThird = need<HTMLButtonElement>(screen.container, ".composer__mic");
      flush(() => touchEvent(micThird, "pointerdown", 100));
      await vi.advanceTimersByTimeAsync(0);
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull();
      flush(() => touchEvent(window, "pointermove", -60));
      expect(screen.container.textContent).toContain(t("chatActions.dictation.releaseLock"));
      flush(() => touchEvent(window, "pointerup", -60));
      await vi.advanceTimersByTimeAsync(0);
      expect(recorderMocks.instances[2]?.stop).not.toHaveBeenCalled();
      expect(screen.container.textContent).toContain(t("chatActions.dictation.locked"));
      flush(() =>
        fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-done")),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(transcribe).toHaveBeenCalledTimes(1);

      // Holding beyond the threshold stops when released.
      recorderMocks.create.mockReset();
      installRecorder();
      const micFourth = need<HTMLButtonElement>(screen.container, ".composer__mic");
      flush(() => touchEvent(micFourth, "pointerdown", 100));
      await vi.advanceTimersByTimeAsync(0);
      expect(query(screen.container, ".composer__dictation-done")).not.toBeNull();
      await vi.advanceTimersByTimeAsync(380);
      flush(() => touchEvent(window, "pointerup", 100));
      await vi.advanceTimersByTimeAsync(0);
      expect(api.transcribeAudio).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("reveals the microphone once a hello greeting adds voice_input", async () => {
    const [revision, setRevision] = createSignal(0);
    const [supported, setSupported] = createSignal(false);
    const commands = {
      supportsVoiceInput: () => supported(),
      connectionRevision: () => revision(),
      command: vi.fn(async () => ({})),
    } as unknown as Commands;
    const screen = mount({ commands });
    expect(query(screen.container, ".composer__mic")).toBeNull();
    flush(() => {
      setSupported(true);
      setRevision((value) => value + 1);
    });
    await waitFor(() => expect(query(screen.container, ".composer__mic")).not.toBeNull());
  });

  it("clears the weak-ink partial and closes the socket when dictation is cancelled", async () => {
    vi.stubGlobal("WebSocket", FakeWebSocket);
    installRecorder();
    const screen = mount();
    await startRecording(screen.container);
    const socket = FakeWebSocket.instances[0];
    if (!socket) throw new Error("no streaming socket");
    socket.open();
    socket.message({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    socket.message({ type: "partial", text: "half a sentence" });
    const partial = await screen.view.findByText("half a sentence");
    expect(partial.getAttribute("aria-live")).toBe("off");

    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-cancel")),
    );
    await waitFor(() => expect(query(screen.container, ".composer__dictation")).toBeNull());
    expect(screen.view.queryByText("half a sentence")).toBeNull();
    expect(socket.jsonFrames().at(-1)).toEqual({ type: "cancel" });
    expect(socket.closeCalls).toBeGreaterThanOrEqual(1);
    expect(screen.draft()).toBe("");
  });

  it("shows weak-ink streaming partials while recording, then inserts Final once and clears them", async () => {
    vi.stubGlobal("WebSocket", FakeWebSocket);
    installRecorder();
    const screen = mount();
    await startRecording(screen.container);
    const socket = FakeWebSocket.instances[0];
    if (!socket) throw new Error("no streaming socket");
    socket.open();
    expect(socket.jsonFrames()).toEqual([
      {
        type: "start",
        stt_provider: "p1",
        stt_model: "m1",
        chat: "h1",
        polish: true,
      },
    ]);
    expect(socket.jsonFrames()[0]).not.toHaveProperty("language");
    socket.message({ type: "ready", stt: "gpt-4o-transcribe", streaming: true });
    const loud = new Int16Array(320).fill(Math.round(0.2 * 0x7fff)).buffer;
    (
      recorderMocks.create.mock.calls.at(-1)?.[0] as { onPcm?: (pcm: ArrayBuffer) => void }
    )?.onPcm?.(loud);
    socket.message({ type: "partial", text: "live words" });

    const partial = await screen.view.findByText("live words");
    expect(partial.getAttribute("aria-live")).toBe("off");
    expect(partial.className).toContain("composer__dictation-partial");
    expect(screen.draft()).toBe("");
    expect(query(screen.container, ".composer__dictation-done")).not.toBeNull();

    flush(() =>
      fireEvent.click(need<HTMLButtonElement>(screen.container, ".composer__dictation-done")),
    );
    await waitFor(() =>
      expect(socket.jsonFrames().some((frame) => frame.type === "finish")).toBe(true),
    );
    socket.message({
      type: "final",
      text: "Live words.",
      raw_text: "live words",
      polished: true,
    });
    await waitFor(() => expect(screen.draft()).toBe("Live words."));
    expect(screen.view.queryByText("live words")).toBeNull();
    await waitFor(() => expect(query(screen.container, ".composer__dictation")).toBeNull());
    expect(screen.container.textContent).toContain(t("chatActions.dictation.polished"));
    flush(() =>
      fireEvent.click(
        screen.view.getByRole("button", { name: t("chatActions.dictation.restore") }),
      ),
    );
    expect(screen.draft()).toBe("live words");
  });

  it("shows mid-recording interruption copy without a Retry button when the recorder fails", async () => {
    installRecorder();
    const screen = mount();
    flush(() =>
      fireEvent.click(screen.view.getByRole("button", { name: t("chatActions.dictation.start") })),
    );
    await screen.view.findByRole("button", { name: t("chatActions.dictation.done") });

    const options = recorderMocks.create.mock.calls.at(-1)?.[0] as
      | { onInterrupted?: (failure: unknown) => void }
      | undefined;
    flush(() => options?.onInterrupted?.(new Error("microphone stream ended")));

    const alert = await screen.view.findByRole("alert");
    expect(alert.textContent).toContain(t("chatActions.dictation.failed.recording"));
    expect(
      screen.view.queryByRole("button", { name: t("chatActions.dictation.retry") }),
    ).toBeNull();
  });
});
