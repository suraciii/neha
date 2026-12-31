import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account as AccountType,
  Approval,
  Bot,
  Chat,
  ChatStatus,
  Commands,
  Group,
  Model,
  Provider,
} from "@/shared/api";
import { cancelCompanionStartRequest, requestCompanionStart } from "@/shared/desktop";
import { api } from "@/shared/http";
import { setLocale, t } from "@/shared/i18n";
import type {
  VoiceSessionCallbacks,
  VoiceSessionOptions,
  VoiceSessionWaitKind,
} from "@/shared/voice";
import Composer from "./Composer";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createChatIdentity } from "./identity";
import { createChatStatus } from "./status";
import { createComposer } from "./useComposer";

const voiceMocks = vi.hoisted(() => ({
  openVoiceSession: vi.fn(),
  stopSpeak: vi.fn(),
  stopVoiceSession: vi.fn(),
}));

vi.mock("@/shared/voice", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/voice")>();
  return {
    ...actual,
    openVoiceSession: voiceMocks.openVoiceSession,
    stopSpeak: voiceMocks.stopSpeak,
    stopVoiceSession: voiceMocks.stopVoiceSession,
  };
});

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
  chat: "chat1",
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

const baseChat = { id: "chat1", bot: "b1" } as unknown as Chat;

// A Group the account can post in: used only to prove the voice entry stays
// out of Groups even when the Space advertises the capability.
const baseGroup = {
  id: "g1",
  name: "Crew",
  owner: "u1",
  everyone: "post",
  members: [],
  deleted_bots: [],
  waiting: null,
} as unknown as Group;

interface FakeSession {
  chatId: string;
  start: ReturnType<typeof vi.fn>;
  hangUp: ReturnType<typeof vi.fn>;
  pressStart: ReturnType<typeof vi.fn>;
  pressEnd: ReturnType<typeof vi.fn>;
  setMode: ReturnType<typeof vi.fn>;
  setMuted: ReturnType<typeof vi.fn>;
  setInputDevice: ReturnType<typeof vi.fn>;
  stopWork: ReturnType<typeof vi.fn>;
  releaseScreenControl: ReturnType<typeof vi.fn>;
}

interface OpenedSession {
  session: FakeSession;
  options: VoiceSessionOptions;
}

let opened: OpenedSession[] = [];

function installVoiceSessions(): void {
  opened = [];
  voiceMocks.openVoiceSession.mockImplementation((options: VoiceSessionOptions) => {
    const session: FakeSession = {
      chatId: options.chatId,
      start: vi.fn(async () => {}),
      hangUp: vi.fn(),
      pressStart: vi.fn(),
      pressEnd: vi.fn(),
      setMode: vi.fn(),
      setMuted: vi.fn(),
      setInputDevice: vi.fn(),
      stopWork: vi.fn(),
      releaseScreenControl: vi.fn(),
    };
    opened.push({ session, options });
    return session;
  });
}

function latestSession(): OpenedSession {
  const last = opened.at(-1);
  if (!last) throw new Error("no voice session was opened");
  return last;
}

function mount(
  options: {
    draft?: string;
    voiceSessionSupported?: boolean;
    voiceInputSupported?: boolean;
    featureFlags?: Record<string, boolean>;
    busy?: boolean;
    chat?: Chat | null;
    group?: Group | null;
    modelBlockedPlaceholder?: string;
    onOpenModelsSettings?: () => void;
    waitInView?: (kind: VoiceSessionWaitKind) => boolean;
    onJumpToWait?: (kind?: VoiceSessionWaitKind) => void;
    screenOpen?: boolean;
    onScreenToggle?: () => void;
    onComposingChange?: (composing: boolean) => void;
  } = {},
) {
  const [draft, setDraft] = createSignal(options.draft ?? "");
  const [bot, setBot] = createSignal<Bot | null>(baseBot);
  const [chat, setChat] = createSignal<Chat | null>(
    options.chat === undefined ? baseChat : options.chat,
  );
  const [group] = createSignal<Group | null>(options.group ?? null);
  const [busy, setBusy] = createSignal(options.busy ?? false);
  const [retiring, setRetiring] = createSignal(false);
  const [featureFlags, setFeatureFlags] = createSignal<Record<string, boolean>>(
    options.featureFlags ?? { voice_realtime: true },
  );
  const [screenOpen, setScreenOpen] = createSignal(options.screenOpen ?? false);
  const [statusValue, setStatusValue] = createSignal<ChatStatus>("idle");
  const [approvals, setApprovals] = createSignal<Approval[]>([]);
  const edits = { count: 0 };
  const onOpenModelsSettings = options.onOpenModelsSettings ?? vi.fn();
  const onOpenPersonalModelsSettings = vi.fn();
  const commands = {
    supportsVoiceInput: () => options.voiceInputSupported ?? true,
    supportsVoiceSession: () => options.voiceSessionSupported ?? true,
    connectionRevision: () => 0,
    command: vi.fn(async () => ({})),
  } as unknown as Commands;
  const models: Model[] = [];
  const providers: Provider[] = [];
  const view = render(() => {
    const identity = createChatIdentity({
      account,
      bot: bot(),
      chat: chat(),
      group: group(),
      bots: [],
      users: [],
    });
    const status = createChatStatus(
      {
        account,
        group: group(),
        bot: bot(),
        chat: chat(),
        get approvals() {
          return approvals();
        },
        credentials: [],
        questions: {},
        get status() {
          return statusValue();
        },
        queue: null,
        waiting: null,
        waitingRun: null,
      } as Parameters<typeof createChatStatus>[0],
      identity,
    );
    const composer = createComposer(
      {
        group: group(),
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
      get chat() {
        return chat();
      },
      get group() {
        return group();
      },
      models,
      providers,
      vendors: [],
      groups: [],
      submitting: false,
      get draft() {
        return draft();
      },
      mobile: false,
      get busy() {
        return busy();
      },
      canStop: false,
      inFlightMode: "steer",
      error: null,
      onRefreshConversation: undefined,
      onBotModel: undefined,
      onOpenModelsSettings,
      onOpenPersonalModelsSettings,
      commands,
      get featureFlags() {
        return featureFlags();
      },
      get screenOpen() {
        return screenOpen();
      },
      onScreenToggle: options.onScreenToggle,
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
          waitInView={options.waitInView}
          canJumpToWait={() => true}
          onJumpToWait={options.onJumpToWait}
          onComposingChange={options.onComposingChange}
          modelBlockedPlaceholder={options.modelBlockedPlaceholder}
        />
      </ChatViewProvider>
    );
  });
  return {
    view,
    container: view.container,
    setDraft,
    setBot,
    setChat,
    setBusy,
    setRetiring,
    setFeatureFlags,
    setScreenOpen: (value: boolean) => flush(() => setScreenOpen(value)),
    setStatus: (value: ChatStatus) => flush(() => setStatusValue(value)),
    setApprovals: (value: Approval[]) => flush(() => setApprovals(value)),
    onOpenModelsSettings,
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

async function openDock(container: HTMLElement): Promise<OpenedSession> {
  flush(() => fireEvent.click(need<HTMLButtonElement>(container, ".composer__voice")));
  await waitFor(() => expect(query(container, ".voice-dock")).not.toBeNull());
  return latestSession();
}

function dockState(container: HTMLElement): string {
  return query<HTMLElement>(container, ".voice-dock__state")?.textContent ?? "";
}

// The Android app tags its Space WebView's user agent and injects a write-only
// nehaVoiceCall object; with both present the Composer talks to the shell.
const NEHA_ANDROID_USER_AGENT =
  "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 NehaAndroid/2026.12.1";

function installAndroidShell(): ReturnType<typeof vi.fn> {
  const postMessage = vi.fn();
  vi.stubGlobal("nehaVoiceCall", { postMessage });
  vi.spyOn(navigator, "userAgent", "get").mockReturnValue(NEHA_ANDROID_USER_AGENT);
  return postMessage;
}

beforeEach(() => {
  localStorage.clear();
  voiceMocks.openVoiceSession.mockReset();
  voiceMocks.stopSpeak.mockReset();
  voiceMocks.stopVoiceSession.mockReset();
  installVoiceSessions();
  vi.spyOn(api, "voiceConfig").mockResolvedValue({
    available: true,
    auto: null,
    models: [],
  });
});

afterEach(() => {
  cancelCompanionStartRequest("voice");
  cancelCompanionStartRequest("dictation");
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

describe("the composer's voice conversation entry", () => {
  it("replaces an empty 1:1 send for a capable Space only", () => {
    const empty = mount();
    const talk = need<HTMLButtonElement>(empty.container, ".composer__voice");
    const dictate = need<HTMLButtonElement>(empty.container, ".composer__mic");
    expect(query(empty.container, ".composer__send")).toBeNull();
    expect(talk.textContent?.trim()).toBe("");
    expect(talk.getAttribute("aria-label")).toBe(t("chatActions.voiceDock.open"));
    expect(talk.getAttribute("title")).toBeNull();
    expect(dictate.textContent?.trim()).toBe("");
    expect(dictate.getAttribute("aria-label")).toBe(t("chatActions.dictation.start"));
    expect(dictate.getAttribute("title")).toBeNull();
    empty.view.unmount();

    const typed = mount({ draft: "Hello" });
    expect(query(typed.container, ".composer__voice")).toBeNull();
    expect(query(typed.container, ".composer__send")).not.toBeNull();
    typed.view.unmount();

    const legacy = mount({ voiceSessionSupported: false });
    expect(query(legacy.container, ".composer__voice")).toBeNull();
    expect(query(legacy.container, ".composer__send")).not.toBeNull();
    legacy.view.unmount();

    const busy = mount({ busy: true });
    expect(query(busy.container, ".composer__voice")).toBeNull();
    expect(query(busy.container, ".composer__send")).not.toBeNull();
    busy.view.unmount();

    const noChat = mount({ chat: null });
    expect(query(noChat.container, ".composer__voice")).toBeNull();
    noChat.view.unmount();

    const blocked = mount({ modelBlockedPlaceholder: "Pick a model first" });
    expect(query(blocked.container, ".composer__voice")).toBeNull();
    blocked.view.unmount();

    const group = mount({ group: baseGroup, chat: null });
    expect(query(group.container, ".composer__voice")).toBeNull();
    group.view.unmount();
  });

  it("opens the dock in place, stops read-aloud first, and uses the device mode", async () => {
    const screen = mount();
    const openedSession = await openDock(screen.container);
    expect(voiceMocks.stopSpeak).toHaveBeenCalledTimes(1);
    expect(openedSession.options.chatId).toBe("chat1");
    expect(openedSession.options.mode).toBe("hands_free");
    expect(openedSession.session.start).toHaveBeenCalledTimes(1);
    expect(query(screen.container, ".composer__voice")).toBeNull();
    expect(query(screen.container, ".composer__send")).toBeNull();
    expect(query(screen.container, ".composer__input")).toBeNull();
    expect(dockState(screen.container)).toBe(t("chatActions.voiceDock.connecting"));
    screen.view.unmount();

    localStorage.setItem("neha.voice.session.mode", "push_to_talk");
    const held = mount();
    const heldSession = await openDock(held.container);
    expect(heldSession.options.mode).toBe("push_to_talk");
    held.view.unmount();
  });

  it("passes the device speech choices and the Bot's voice to the session", async () => {
    localStorage.setItem(
      "neha.voice.dictation.stt",
      JSON.stringify({ providerId: "p-stt", modelId: "m-stt" }),
    );
    localStorage.setItem(
      "neha.voice.speech.tts",
      JSON.stringify({ providerId: "p-tts", modelId: "m-tts" }),
    );
    localStorage.setItem(
      "neha.voice.speech.botVoice",
      JSON.stringify({ b1: "nova", other: "echo" }),
    );

    const chosen = mount();
    const { options } = await openDock(chosen.container);
    expect(options.sttProviderId).toBe("p-stt");
    expect(options.sttModelId).toBe("m-stt");
    expect(options.ttsProviderId).toBe("p-tts");
    expect(options.ttsModelId).toBe("m-tts");
    expect(options.voice).toBe("nova");
    expect(options.locale).toBe("en-US");
    chosen.view.unmount();

    try {
      setLocale("zh-CN");
      const chinese = mount();
      const chineseSession = await openDock(chinese.container);
      expect(chineseSession.options.locale).toBe("zh-CN");
      chinese.view.unmount();
    } finally {
      setLocale("en-US");
    }

    localStorage.clear();
    const automatic = mount();
    const automaticSession = await openDock(automatic.container);
    expect(automaticSession.options.sttProviderId).toBeUndefined();
    expect(automaticSession.options.sttModelId).toBeUndefined();
    expect(automaticSession.options.ttsProviderId).toBeUndefined();
    expect(automaticSession.options.ttsModelId).toBeUndefined();
    expect(automaticSession.options.voice).toBeUndefined();
    expect(automaticSession.options.locale).toBe("en-US");
    automatic.view.unmount();
  });

  it("shows the live transcript preview and the echo-cancellation hint from the session", async () => {
    const screen = mount();
    const { options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;
    const preview = () => query(screen.container, ".voice-dock__preview");
    const hint = () => query<HTMLElement>(screen.container, ".voice-dock__hint")?.textContent ?? "";

    flush(() => callbacks.onPhase?.("listening"));
    // AEC is unknown until the loopback reports back: the Dock keeps the
    // ordinary listening hint and only suggests headphones on a definite false.
    expect(hint()).toBe(t("chatActions.voiceDock.listeningHint"));
    flush(() => callbacks.onAec?.(false));
    expect(hint()).toBe(t("chatActions.voiceDock.aecUnavailable"));
    flush(() => callbacks.onAec?.(true));
    expect(hint()).toBe(t("chatActions.voiceDock.listeningHint"));

    flush(() => callbacks.onTranscript?.({ kind: "partial", text: "remind me to" }));
    expect(preview()?.textContent).toBe("remind me to");
    flush(() => callbacks.onTranscript?.({ kind: "partial", text: "remind me to call Ada" }));
    expect(preview()?.textContent).toBe("remind me to call Ada");
    // A final transcript is committed by the Space; the preview clears.
    flush(() => callbacks.onTranscript?.({ kind: "final", text: "Remind me to call Ada." }));
    expect(preview()).toBeNull();

    // An abandoned utterance clears the preview without a final transcript.
    flush(() => callbacks.onTranscript?.({ kind: "partial", text: "never mind" }));
    expect(preview()?.textContent).toBe("never mind");
    flush(() => callbacks.onTranscriptClear?.());
    expect(preview()).toBeNull();

    // A close also clears the preview.
    flush(() => callbacks.onTranscript?.({ kind: "partial", text: "one more thing" }));
    expect(preview()).not.toBeNull();
    flush(() => callbacks.onClose?.({ reason: "hangup" }));
    await waitFor(() => expect(query(screen.container, ".voice-dock")).toBeNull());
    expect(preview()).toBeNull();
  });

  it("drives the dock from the session's callbacks", async () => {
    const screen = mount();
    const { options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;

    flush(() => callbacks.onPhase?.("speaking"));
    expect(dockState(screen.container)).toBe(
      t("chatActions.voiceDock.speaking", { name: "Scout" }),
    );

    flush(() => {
      callbacks.onWaiting?.({ kind: "question", summary: "Which file?" });
      callbacks.onPhase?.("waiting");
    });
    expect(screen.container.textContent).toContain(t("chatActions.voiceDock.answerAloudHint"));
    expect(dockState(screen.container)).toBe(t("chatActions.voiceDock.yourTurn"));

    flush(() => {
      callbacks.onMode?.("push_to_talk");
      callbacks.onMute?.(true);
    });
    expect(query(screen.container, ".voice-dock__talk")).not.toBeNull();
    expect(screen.container.querySelector(".voice-dock__mute")?.getAttribute("aria-pressed")).toBe(
      "true",
    );

    flush(() => {
      callbacks.onError?.({ kind: "no-model", recoverable: false });
      callbacks.onPhase?.("failed");
    });
    expect(screen.container.textContent).toContain(
      "No speech-to-text Model is connected yet. Add one in Settings → Models.",
    );
    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "Open model settings" })));
    expect(screen.onOpenModelsSettings).toHaveBeenCalledTimes(1);

    // The failed session stays in the dock until the reader leaves it.
    expect(query(screen.container, ".voice-dock")).not.toBeNull();
    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "Switch to keyboard" })));
    await waitFor(() => expect(query(screen.container, ".composer__input")).not.toBeNull());
    expect(query(screen.container, ".voice-dock")).toBeNull();
  });

  it("keeps composer wait notices quiet while the dock is live and restores them on exit", async () => {
    const screen = mount();
    await openDock(screen.container);
    const approval = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "chat1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    } as Approval;
    screen.setApprovals([approval]);
    screen.setStatus("waiting");
    expect(query(screen.container, ".composer__pending")).toBeNull();

    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "Switch to keyboard" })));
    await waitFor(() => expect(query(screen.container, ".composer__input")).not.toBeNull());
    expect(need(screen.container, ".composer__pending").textContent).toContain(
      t("chat.composer.approvalNotice"),
    );
  });

  it("offers the card jump only outside the stream view and names the wait kind", async () => {
    const [inView, setInView] = createSignal(false);
    const onJumpToWait = vi.fn();
    const screen = mount({ waitInView: () => inView(), onJumpToWait });
    const { options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;
    flush(() => {
      callbacks.onWaiting?.({ kind: "approval", summary: "Approve the write" });
      callbacks.onPhase?.("waiting");
    });
    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "View card" })));
    expect(onJumpToWait).toHaveBeenCalledWith("approval");

    flush(() => setInView(true));
    expect(screen.view.queryByRole("button", { name: "View card" })).toBeNull();
  });

  it("switches back to the keyboard and hangs up from the dock", async () => {
    const screen = mount();
    const first = await openDock(screen.container);
    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "Switch to keyboard" })));
    expect(first.session.hangUp).toHaveBeenCalled();
    await waitFor(() => expect(query(screen.container, ".composer__input")).not.toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        need<HTMLTextAreaElement>(screen.container, ".composer__input"),
      ),
    );

    const second = await openDock(screen.container);
    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "Hang up" })));
    expect(second.session.hangUp).toHaveBeenCalled();
    await waitFor(() => expect(query(screen.container, ".voice-dock")).toBeNull());
    expect(query(screen.container, ".composer__voice")).not.toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        need<HTMLTextAreaElement>(screen.container, ".composer__input"),
      ),
    );
  });

  it("focuses the dock on open and hangs up on Escape", async () => {
    const screen = mount();
    const openedSession = await openDock(screen.container);
    const dock = need<HTMLElement>(screen.container, ".voice-dock");
    await waitFor(() => expect(document.activeElement).toBe(dock));

    flush(() => fireEvent.keyDown(dock, { key: "Escape" }));
    expect(openedSession.session.hangUp).toHaveBeenCalled();
    await waitFor(() => expect(query(screen.container, ".voice-dock")).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        need<HTMLTextAreaElement>(screen.container, ".composer__input"),
      ),
    );
  });

  it("offers a retry after a connection failure and closes on an external hang-up", async () => {
    const screen = mount();
    const { options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;
    const failure = { kind: "network" as const, recoverable: true };
    flush(() => {
      callbacks.onError?.(failure);
      callbacks.onPhase?.("failed");
      callbacks.onClose?.({ reason: "failed", failure });
    });
    expect(query(screen.container, ".voice-dock")).not.toBeNull();
    expect(screen.view.getByRole("alert").textContent).toContain(
      t("chatActions.voiceDock.sessionFailed"),
    );

    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(opened).toHaveLength(2));
    expect(opened[0]?.session.hangUp).toHaveBeenCalled();
    expect(opened[1]?.session.start).toHaveBeenCalled();
    expect(query(screen.container, ".voice-dock")).not.toBeNull();

    // A hang-up from another surface (read-aloud, hiding the window) closes it.
    const current = latestSession();
    flush(() => current.options.callbacks?.onClose?.({ reason: "hangup" }));
    await waitFor(() => expect(query(screen.container, ".voice-dock")).toBeNull());
    expect(query(screen.container, ".composer__input")).not.toBeNull();
  });

  it("hangs up when the Chat changes or the composer unmounts, but keeps a live call when the window or page hides", async () => {
    const switched = mount();
    const switchedSession = await openDock(switched.container);
    flush(() => switched.setChat({ id: "chat2", bot: "b1" } as unknown as Chat));
    expect(switchedSession.session.hangUp).toHaveBeenCalled();
    await waitFor(() => expect(query(switched.container, ".voice-dock")).toBeNull());
    switched.view.unmount();

    const hiddenWindow = mount();
    const hiddenSession = await openDock(hiddenWindow.container);
    window.dispatchEvent(new Event("neha:window-hidden"));
    expect(hiddenSession.session.hangUp).not.toHaveBeenCalled();
    expect(query(hiddenWindow.container, ".voice-dock")).not.toBeNull();
    flush(() => hiddenSession.options.callbacks?.onClose?.({ reason: "hangup" }));
    await waitFor(() => expect(query(hiddenWindow.container, ".voice-dock")).toBeNull());
    hiddenWindow.view.unmount();

    const hiddenPage = mount();
    const pageSession = await openDock(hiddenPage.container);
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    try {
      document.dispatchEvent(new Event("visibilitychange"));
    } finally {
      Object.defineProperty(document, "hidden", { configurable: true, value: false });
    }
    expect(pageSession.session.hangUp).not.toHaveBeenCalled();
    expect(query(hiddenPage.container, ".voice-dock")).not.toBeNull();
    flush(() => pageSession.options.callbacks?.onClose?.({ reason: "hangup" }));
    await waitFor(() => expect(query(hiddenPage.container, ".voice-dock")).toBeNull());
    hiddenPage.view.unmount();

    const unmounted = mount();
    const unmountedSession = await openDock(unmounted.container);
    unmounted.view.unmount();
    expect(unmountedSession.session.hangUp).toHaveBeenCalled();
  });

  it("hangs up when the visit starts retiring", async () => {
    const screen = mount();
    const { session } = await openDock(screen.container);
    flush(() => screen.setRetiring(true));
    expect(session.hangUp).toHaveBeenCalled();
    await waitFor(() => expect(query(screen.container, ".voice-dock")).toBeNull());
  });

  it("hides the voice conversation entry when voice_realtime is off while keeping dictation", () => {
    const screen = mount({ featureFlags: {} });
    expect(query(screen.container, ".composer__voice")).toBeNull();
    expect(query(screen.container, ".composer__mic")).not.toBeNull();
  });

  it("shows the live voice tag for native and keeps the call when voice_live_talker turns off", async () => {
    const screen = mount({ featureFlags: { voice_realtime: true, voice_live_talker: true } });
    const { session, options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;
    expect(screen.view.queryByText("Live voice")).toBeNull();

    flush(() =>
      callbacks.onReady?.({
        streamingStt: false,
        ttsWire: "http",
        mode: "hands_free",
        serverVad: false,
        engine: "native",
        dialogModel: "gpt-realtime",
      }),
    );
    expect(screen.view.getByText("Live voice")).toBeTruthy();

    flush(() => callbacks.onEngineChanged?.({ engine: "cascade", reason: "flag_off" }));
    expect(screen.view.queryByText("Live voice")).toBeNull();
    flush(() => callbacks.onEngineChanged?.({ engine: "native" }));
    expect(screen.view.getByText("Live voice")).toBeTruthy();

    // Retiring the native flag keeps the call alive and removes only the tag.
    flush(() => screen.setFeatureFlags({ voice_realtime: true, voice_live_talker: false }));
    expect(screen.view.queryByText("Live voice")).toBeNull();
    expect(session.hangUp).not.toHaveBeenCalled();
    expect(screen.view.queryByRole("button", { name: "Hang up" })).not.toBeNull();

    // Turning voice_realtime off still hangs up immediately.
    flush(() => screen.setFeatureFlags({ voice_realtime: false }));
    expect(session.hangUp).toHaveBeenCalled();
    await waitFor(() => expect(screen.view.queryByRole("button", { name: "Hang up" })).toBeNull());
  });

  it("opens the Screen on Take control, keeps the mic live, and releases it from the Dock", async () => {
    const onScreenToggle = vi.fn();
    const screen = mount({
      featureFlags: { voice_realtime: true, voice_live_talker: true },
      screenOpen: false,
      onScreenToggle,
    });
    const { session, options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;
    flush(() =>
      callbacks.onReady?.({
        streamingStt: false,
        ttsWire: "http",
        mode: "hands_free",
        serverVad: false,
        engine: "native",
      }),
    );
    expect(screen.view.queryByText(/You are controlling the Screen/)).toBeNull();

    flush(() => callbacks.onScreenControl?.({ controlled: true, openScreen: true }));
    expect(onScreenToggle).toHaveBeenCalledTimes(1);
    expect(
      screen.view.getByText("You are controlling the Screen. Say I'm done or select I'm done."),
    ).toBeTruthy();
    expect(
      screen.view.getByRole<HTMLButtonElement>("button", { name: "Mute microphone" }).disabled,
    ).toBe(false);

    // The Space asked to open the Screen; the existing toggle opened it. While
    // the prop still says closed, Open screen is offered and invokes the same
    // toggle; once the parent reports it open, the redundant action disappears.
    const open = screen.view.getByRole("button", { name: "Open screen" });
    flush(() => fireEvent.click(open));
    expect(onScreenToggle).toHaveBeenCalledTimes(2);
    screen.setScreenOpen(true);
    expect(screen.view.queryByRole("button", { name: "Open screen" })).toBeNull();

    flush(() => fireEvent.click(screen.view.getByRole("button", { name: "I'm done" })));
    expect(session.releaseScreenControl).toHaveBeenCalledTimes(1);
    expect(session.hangUp).not.toHaveBeenCalled();

    flush(() => callbacks.onScreenControl?.({ controlled: false, openScreen: false }));
    expect(screen.view.queryByText(/You are controlling the Screen/)).toBeNull();
    expect(screen.view.queryByRole("button", { name: "I'm done" })).toBeNull();
  });

  it("keeps Screen control across engine fallback and native flag retirement until the Space releases it", async () => {
    const screen = mount({
      featureFlags: { voice_realtime: true, voice_live_talker: true },
      onScreenToggle: vi.fn(),
    });
    const { session, options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;
    const ready = {
      streamingStt: false,
      ttsWire: "http",
      mode: "hands_free" as const,
      serverVad: false,
      engine: "native" as const,
    };

    flush(() => callbacks.onReady?.(ready));
    flush(() => callbacks.onScreenControl?.({ controlled: true, openScreen: false }));
    expect(screen.view.getByText(/You are controlling the Screen/)).toBeTruthy();

    // A native fallback keeps the call and the controlled prompt; the Space
    // owns the Screen lease and sends the authoritative ScreenControl frame.
    flush(() => callbacks.onEngineChanged?.({ engine: "cascade", reason: "flag_off" }));
    expect(screen.view.getByText(/You are controlling the Screen/)).toBeTruthy();
    expect(session.hangUp).not.toHaveBeenCalled();

    flush(() => callbacks.onEngineChanged?.({ engine: "native" }));
    expect(screen.view.getByText(/You are controlling the Screen/)).toBeTruthy();

    // Retiring the Labs flag keeps the call and the prompt too.
    flush(() => screen.setFeatureFlags({ voice_realtime: true, voice_live_talker: false }));
    expect(screen.view.getByText(/You are controlling the Screen/)).toBeTruthy();
    expect(session.hangUp).not.toHaveBeenCalled();
    expect(screen.view.queryByRole("button", { name: "Hang up" })).not.toBeNull();

    // Only the Space releasing control retires the prompt.
    flush(() => callbacks.onScreenControl?.({ controlled: false, openScreen: false }));
    expect(screen.view.queryByText(/You are controlling the Screen/)).toBeNull();
  });

  it("offers Stop while thinking or working and sends stopWork without hanging up", async () => {
    const screen = mount();
    const { session, options } = await openDock(screen.container);
    const callbacks = options.callbacks as VoiceSessionCallbacks;

    flush(() => callbacks.onPhase?.("thinking"));
    const stop = screen.view.getByRole("button", { name: "Stop" });
    fireEvent.click(stop);
    expect(session.stopWork).toHaveBeenCalledTimes(1);
    expect(session.hangUp).not.toHaveBeenCalled();

    flush(() => callbacks.onPhase?.("working"));
    expect(screen.view.getByRole("button", { name: "Stop" })).toBeTruthy();
    flush(() => callbacks.onPhase?.("listening"));
    expect(screen.view.queryByRole("button", { name: "Stop" })).toBeNull();
  });

  it("acknowledges a Companion start request after opening the Dock", async () => {
    const screen = mount();
    const handled = vi.fn();
    flush(() => requestCompanionStart("voice", "b1", { onHandled: handled }));
    await waitFor(() => expect(handled).toHaveBeenCalledTimes(1));
    expect(opened).toHaveLength(1);
    expect(screen.view.getByRole("button", { name: "Hang up" })).toBeTruthy();
  });

  it("restarts a failed voice session on a Companion start request while leaving a live session alone", async () => {
    const screen = mount();
    const firstHandled = vi.fn();
    flush(() => requestCompanionStart("voice", "b1", { onHandled: firstHandled }));
    await waitFor(() => expect(firstHandled).toHaveBeenCalledTimes(1));
    expect(opened).toHaveLength(1);
    const first = latestSession();
    const callbacks = first.options.callbacks as VoiceSessionCallbacks;

    // A live session stays untouched when another Companion start arrives.
    flush(() => callbacks.onPhase?.("listening"));
    const liveHandled = vi.fn();
    flush(() => requestCompanionStart("voice", "b1", { onHandled: liveHandled }));
    expect(liveHandled).toHaveBeenCalledTimes(1);
    expect(opened).toHaveLength(1);
    expect(first.session.hangUp).not.toHaveBeenCalled();

    // Once the session fails, a Companion start recovers by opening a fresh one.
    const failure = { kind: "network" as const, recoverable: true };
    flush(() => {
      callbacks.onError?.(failure);
      callbacks.onPhase?.("failed");
      callbacks.onClose?.({ reason: "failed", failure });
    });
    expect(screen.view.getByRole("alert").textContent).toContain(
      t("chatActions.voiceDock.sessionFailed"),
    );

    const retryHandled = vi.fn();
    flush(() => requestCompanionStart("voice", "b1", { onHandled: retryHandled }));
    await waitFor(() => expect(opened).toHaveLength(2));
    expect(retryHandled).toHaveBeenCalledTimes(1);
    expect(first.session.hangUp).toHaveBeenCalled();
    expect(opened[1]?.session.start).toHaveBeenCalledTimes(1);
    expect(screen.view.getByRole("button", { name: "Hang up" })).toBeTruthy();
  });

  it("delivers a queued Companion start for Bot B after switching away from Bot A without cancelling it", async () => {
    const screen = mount();
    // Start an active voice session on Bot A first so switching to Bot B triggers
    // conversationKey cleanup in the same reactive flush.
    const firstHandled = vi.fn();
    flush(() => requestCompanionStart("voice", "b1", { onHandled: firstHandled }));
    await waitFor(() => expect(firstHandled).toHaveBeenCalledTimes(1));
    expect(opened).toHaveLength(1);
    const botASession = latestSession().session;

    // Queue a Companion start for Bot B while Composer still shows Bot A.
    const secondHandled = vi.fn();
    requestCompanionStart("voice", "b2", { onHandled: secondHandled });
    expect(secondHandled).not.toHaveBeenCalled();

    // Switch the same mounted Composer from Bot A -> Bot B.
    flush(() => {
      screen.setBot({ ...baseBot, id: "b2", name: "Beta", chat: "c2" });
      screen.setChat({ ...baseChat, id: "c2", bot: "b2" });
    });

    await waitFor(() => expect(secondHandled).toHaveBeenCalledTimes(1));
    expect(botASession.hangUp).toHaveBeenCalled();
    expect(opened).toHaveLength(2);
    expect(opened[1]?.options.chatId).toBe("c2");
    expect(screen.view.getByRole("button", { name: "Hang up" })).toBeTruthy();
  });

  it("tracks IME composition on the Group composer field", () => {
    const onComposingChange = vi.fn();
    const screen = mount({ group: baseGroup, onComposingChange });
    const input = screen.view.getByRole("combobox");
    fireEvent.compositionStart(input);
    expect(onComposingChange).toHaveBeenLastCalledWith(true);
    fireEvent.compositionEnd(input);
    expect(onComposingChange).toHaveBeenLastCalledWith(false);
  });

  it("hangs up an active voice conversation when voice_realtime turns off", async () => {
    const screen = mount({ featureFlags: { voice_realtime: true } });
    const { session } = await openDock(screen.container);
    flush(() => screen.setFeatureFlags({ voice_realtime: false }));
    expect(session.hangUp).toHaveBeenCalled();
    await waitFor(() => expect(query(screen.container, ".voice-dock")).toBeNull());
    expect(query(screen.container, ".composer__voice")).toBeNull();
  });
});

describe("the Android shell's voice call channel", () => {
  const STARTED = ['{"event":"started"}'];
  const ENDED = ['{"event":"ended"}'];

  it("tells the shell when the conversation opens and ends, including a start that fails at once", async () => {
    // A session whose start fails before its first await closes in the same
    // task as it opened: the shell must see started then ended, never one alone.
    const failing = installAndroidShell();
    voiceMocks.openVoiceSession.mockImplementation((options: VoiceSessionOptions) => {
      const failure = { kind: "network" as const, recoverable: true };
      const session: FakeSession = {
        chatId: options.chatId,
        start: vi.fn(async () => {
          options.callbacks?.onClose?.({ reason: "failed", failure });
        }),
        hangUp: vi.fn(),
        pressStart: vi.fn(),
        pressEnd: vi.fn(),
        setMode: vi.fn(),
        setMuted: vi.fn(),
        setInputDevice: vi.fn(),
        stopWork: vi.fn(),
        releaseScreenControl: vi.fn(),
      };
      opened.push({ session, options });
      return session;
    });
    const screen = mount();
    await openDock(screen.container);
    expect(failing.mock.calls).toEqual([STARTED, ENDED]);
    screen.view.unmount();

    // A conversation the User hangs up from the Dock reports both ends too.
    installVoiceSessions();
    const posted = installAndroidShell();
    const hungUp = mount();
    const current = await openDock(hungUp.container);
    expect(posted.mock.calls).toEqual([STARTED]);
    // Like the real session, hangUp() closes once and ignores the repeat call
    // the Dock's own cleanup makes.
    let closed = false;
    current.session.hangUp.mockImplementation(() => {
      if (closed) return;
      closed = true;
      current.options.callbacks?.onClose?.({ reason: "hangup" });
    });
    flush(() => fireEvent.click(hungUp.view.getByRole("button", { name: "Hang up" })));
    await waitFor(() => expect(query(hungUp.container, ".voice-dock")).toBeNull());
    expect(posted.mock.calls).toEqual([STARTED, ENDED]);
    // Leaving the Space afterwards sends nothing more.
    hungUp.view.unmount();
    expect(posted.mock.calls).toEqual([STARTED, ENDED]);
  });

  it("ends the conversation when the shell's notification says so, once", async () => {
    installAndroidShell();
    const screen = mount();
    const current = await openDock(screen.container);
    const dispatch = () => window.dispatchEvent(new CustomEvent("neha:voice-call-stop"));

    flush(dispatch);
    expect(voiceMocks.stopVoiceSession).toHaveBeenCalledTimes(1);
    // The real stopVoiceSession hangs the session up, which closes the Dock.
    flush(() => current.options.callbacks?.onClose?.({ reason: "hangup" }));
    await waitFor(() => expect(query(screen.container, ".voice-dock")).toBeNull());

    // The listener left with the conversation.
    flush(dispatch);
    expect(voiceMocks.stopVoiceSession).toHaveBeenCalledTimes(1);
  });

  it("ignores the channel outside the Android app", async () => {
    const posted = vi.fn();
    vi.stubGlobal("nehaVoiceCall", { postMessage: posted });
    const screen = mount();
    await openDock(screen.container);
    flush(() => window.dispatchEvent(new CustomEvent("neha:voice-call-stop")));
    expect(posted).not.toHaveBeenCalled();
    expect(voiceMocks.stopVoiceSession).not.toHaveBeenCalled();
  });
});
