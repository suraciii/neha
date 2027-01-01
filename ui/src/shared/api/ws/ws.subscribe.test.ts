import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { detectBrowserTimeZone, setTimeZonePreference } from "@/shared/lib/format";
import { PROTOCOL_VERSION } from "../wire";
import {
  Commands,
  FOREGROUND_FRAME_GRACE_MS,
  HEARTBEAT_STALE_MS,
  PROBE_TIMEOUT_MS,
  SERVER_HEARTBEAT_MS,
  type SubscriptionHandlers,
  VISIBILITY_AWAY_MS,
} from "./ws";

type Listener = (event: { data?: string }) => void;

// The protocol version the Space speaks, as `PROTOCOL_VERSION` in
// `crates/neha/src/surface.rs` states it. The fake Space refuses a hello that
// greets with any other version, so a stale browser version fails these tests.
const SERVER_PROTOCOL_VERSION = PROTOCOL_VERSION;

class FakeSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  static instances: FakeSocket[] = [];
  static pages: Array<{ cursor: string }> = [{ cursor: "5" }];
  // The version the fake Space speaks; a test sets another to model a Space
  // that is not the one this client expects.
  static accepts = SERVER_PROTOCOL_VERSION;
  // The version the fake Space echoes when it accepts a newer client, to
  // model a negotiation that landed on an older protocol.
  static helloVersion: number | null = null;
  // A socket that closes before it ever opens, so no session is established.
  static failsToOpen = false;
  // A test sets this to model an upgrade the Space refuses with HTTP 401: the
  // browser never sees the protocol, only a socket that closes.
  static refuseUpgrade = false;
  // Models a browser where `error` fires first and `close` arrives on a later
  // macrotask instead of synchronously inside `close()`.
  static asyncRefuseUpgrade = false;
  // Models a browser that moves to CLOSING and delivers already-buffered
  // message frames before the `close` event arrives.
  static deferClose = false;
  // When true, the Space transitions the socket to CLOSING right after sending
  // `hello`, before the client's `hello.then` microtask runs.
  static closeAfterHello = false;
  // The client build the Space serves; null answers no release.
  static release: string | null = null;
  // The subscription capabilities the fake Space advertises.
  static capabilities: string[] = [
    "subscribe_tail",
    "message_files_v1",
    "outgoing_draft_v1",
    "automation_workdays",
    "feature_flags",
    "labs",
    "voice_input",
    "voice_speech",
    "voice_session",
    "window_previews",
    "deferred_wakes",
  ];
  // When set, the Space refuses this page's protocol and names its own build.
  static outdated: string | null = null;
  // When true, the Space opens the socket but never answers hello, so a test
  // can model a connection that is OPEN but not greeted.
  static holdHello = false;
  // Runs once a hello frame is sent, before the fake Space answers it, for a
  // test that must act while the greeting is still in flight.
  static onHelloSent: (() => void) | null = null;
  // When true, a command write throws the way a browser refuses a write to a
  // socket that is closing. The failed frame is not recorded as sent.
  static failCommandSends = false;
  // A command name an older Space cannot decode: it answers the frame with a
  // protocol_error that names no request id.
  static refuseCommand: string | null = null;
  // When true, a command the fake Space accepts answers with an empty result.
  static answerCommands = false;

  readyState = FakeSocket.CONNECTING;
  readonly sent: Array<Record<string, unknown>> = [];
  // The exact wire text of each frame in `sent`, for tests that must prove a
  // repeated frame was not re-serialized from mutated arguments.
  readonly sentRaw: string[] = [];
  private readonly asyncClose: boolean;
  private listeners = new Map<string, Set<Listener>>();

  constructor() {
    this.asyncClose = FakeSocket.asyncRefuseUpgrade;
    FakeSocket.instances.push(this);
    queueMicrotask(() => {
      if (FakeSocket.failsToOpen) {
        this.readyState = FakeSocket.CLOSED;
        this.emit("close");
        return;
      }
      if (FakeSocket.refuseUpgrade) {
        // A real browser reports a refused upgrade as error, then close.
        this.emit("error");
        this.readyState = FakeSocket.CLOSED;
        this.emit("close");
        return;
      }
      if (FakeSocket.asyncRefuseUpgrade) {
        this.emit("error");
        window.setTimeout(() => {
          this.readyState = FakeSocket.CLOSED;
          this.emit("close");
        }, 10);
        return;
      }
      this.readyState = FakeSocket.OPEN;
      this.emit("open");
    });
  }

  addEventListener(type: string, listener: Listener) {
    let listeners = this.listeners.get(type);
    if (!listeners) {
      listeners = new Set();
      this.listeners.set(type, listeners);
    }
    listeners.add(listener);
  }

  removeEventListener(type: string, listener: Listener) {
    this.listeners.get(type)?.delete(listener);
  }

  send(raw: string) {
    const frame = JSON.parse(raw) as Record<string, unknown>;
    if (FakeSocket.failCommandSends && frame.type === "command") {
      throw new Error("the socket is closing");
    }
    this.sent.push(frame);
    this.sentRaw.push(raw);
    if (frame.type === "hello") {
      queueMicrotask(() => FakeSocket.onHelloSent?.());
      if (FakeSocket.holdHello) return;
      queueMicrotask(() => {
        if (FakeSocket.outdated !== null) {
          this.message({
            type: "protocol_error",
            message: `this page speaks another protocol version`,
            code: "unsupported_version",
            release: FakeSocket.outdated,
          });
          return;
        }
        if (frame.version !== FakeSocket.accepts) {
          this.message({
            type: "protocol_error",
            message: `this Space speaks protocol version ${FakeSocket.accepts}`,
          });
          return;
        }
        this.message({
          type: "hello",
          version: FakeSocket.helloVersion ?? FakeSocket.accepts,
          capabilities: FakeSocket.capabilities,
          ...(FakeSocket.release === null ? {} : { release: FakeSocket.release }),
        });
        if (FakeSocket.closeAfterHello) {
          this.readyState = 2;
        }
      });
    }
    if (frame.type === "subscribe") {
      for (const page of FakeSocket.pages) {
        queueMicrotask(() => this.message({ type: "snapshot", cursor: page.cursor, events: [] }));
      }
    }
    if (frame.type === "command") {
      const command = frame.command as { name?: string } | undefined;
      if (FakeSocket.refuseCommand !== null && command?.name === FakeSocket.refuseCommand) {
        queueMicrotask(() =>
          this.message({ type: "protocol_error", message: "the frame is not valid JSON" }),
        );
        return;
      }
      if (FakeSocket.answerCommands) {
        queueMicrotask(() => this.message({ type: "confirmed", id: frame.id, result: {} }));
      }
    }
  }

  closeLater() {
    this.readyState = 2;
  }

  close() {
    if (this.asyncClose) {
      this.readyState = 2;
      return;
    }
    if (FakeSocket.deferClose && this.readyState === FakeSocket.OPEN) {
      this.readyState = FakeSocket.CLOSING;
      return;
    }
    this.readyState = FakeSocket.CLOSED;
    this.emit("close");
  }

  finishClose() {
    this.readyState = FakeSocket.CLOSED;
    this.emit("close");
  }

  message(value: unknown) {
    this.emit("message", { data: JSON.stringify(value) });
  }

  private emit(type: string, event: { data?: string } = {}) {
    for (const listener of this.listeners.get(type) ?? []) listener(event);
  }
}

// Carries the client through the microtasks of a command's connect, hello, and
// send steps. Fake timers keep the real microtask queue, so awaiting is enough;
// `advanceTimersByTimeAsync(0)` also flushes promises a fired timer created.
async function settle(): Promise<void> {
  for (let turn = 0; turn < 10; turn += 1) await Promise.resolve();
  await vi.advanceTimersByTimeAsync(0);
}

// Carries a zone change through the check macrotask, the close it causes, and
// the immediate reconnect that follows. The second hop needs a millisecond: a
// timer scheduled from inside a timer is not due at the same instant.
async function settleTimeZoneRefresh(): Promise<void> {
  await settle();
  await vi.advanceTimersByTimeAsync(1);
  await settle();
}

afterEach(() => {
  flush(() => setTimeZonePreference("system"));
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  FakeSocket.instances = [];
  FakeSocket.pages = [{ cursor: "5" }];
  FakeSocket.accepts = SERVER_PROTOCOL_VERSION;
  FakeSocket.helloVersion = null;
  FakeSocket.failsToOpen = false;
  FakeSocket.refuseUpgrade = false;
  FakeSocket.asyncRefuseUpgrade = false;
  FakeSocket.deferClose = false;
  FakeSocket.closeAfterHello = false;
  FakeSocket.release = null;
  FakeSocket.capabilities = [
    "subscribe_tail",
    "message_files_v1",
    "outgoing_draft_v1",
    "automation_workdays",
    "feature_flags",
    "labs",
    "voice_input",
    "voice_speech",
    "voice_session",
    "window_previews",
    "deferred_wakes",
  ];
  FakeSocket.outdated = null;
  FakeSocket.holdHello = false;
  FakeSocket.onHelloSent = null;
  FakeSocket.failCommandSends = false;
  FakeSocket.refuseCommand = null;
  FakeSocket.answerCommands = false;
  document.querySelector('meta[name="neha-build"]')?.remove();
});

// A valid zone the host is not in, so a pinned choice always changes the
// session zone whatever machine runs the test.
function pinnedZone(): string {
  return detectBrowserTimeZone() === "Pacific/Kiritimati"
    ? "Pacific/Pago_Pago"
    : "Pacific/Kiritimati";
}

describe("record subscription", () => {
  it("greets the Space with the protocol version it speaks", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const handlers: SubscriptionHandlers = { onSnapshot: vi.fn() };
    const commands = new Commands();

    expect(commands.supportsAutomations()).toBe(false);
    // The Space's version is unknown before the hello: a process surface waits
    // for the greeting instead of asking a Space that may predate the command.
    expect(commands.supportsBackgroundProcesses()).toBe(false);
    expect(commands.supportsChatSuggestions()).toBe(false);
    expect(commands.supportsChatNextPrompt()).toBe(false);
    expect(commands.supportsMessageFiles()).toBe(false);
    expect(commands.supportsFeatureFlags()).toBe(false);
    expect(commands.supportsLabs()).toBe(false);
    expect(commands.supportsVoiceInput()).toBe(false);
    expect(commands.supportsVoiceSpeech()).toBe(false);
    expect(commands.supportsVoiceSession()).toBe(false);
    expect(commands.supportsOutgoingDraftEdits()).toBe(false);
    expect(commands.supportsWindowPreviews()).toBe(false);
    expect(commands.supportsDeferredWakes()).toBe(false);
    expect(commands.serverProtocolVersion()).toBeNull();
    await commands.subscribe(handlers);
    const socket = FakeSocket.instances[0];
    if (!socket) throw new Error("no Space socket");
    expect(PROTOCOL_VERSION).toBe(SERVER_PROTOCOL_VERSION);
    expect(commands.supportsAutomations()).toBe(true);
    expect(commands.supportsBackgroundProcesses()).toBe(true);
    expect(commands.supportsChatSuggestions()).toBe(true);
    expect(commands.supportsChatNextPrompt()).toBe(true);
    expect(commands.supportsMessageFiles()).toBe(true);
    expect(commands.supportsFeatureFlags()).toBe(true);
    expect(commands.supportsLabs()).toBe(true);
    expect(commands.supportsVoiceInput()).toBe(true);
    expect(commands.supportsVoiceSpeech()).toBe(true);
    expect(commands.supportsVoiceSession()).toBe(true);
    expect(commands.supportsOutgoingDraftEdits()).toBe(true);
    expect(commands.supportsWindowPreviews()).toBe(true);
    expect(commands.supportsDeferredWakes()).toBe(true);
    expect(commands.serverProtocolVersion()).toBe(SERVER_PROTOCOL_VERSION);
    expect(socket.sent.find((frame) => frame.type === "hello")).toEqual({
      type: "hello",
      version: SERVER_PROTOCOL_VERSION,
      time_zone: new Intl.DateTimeFormat().resolvedOptions().timeZone,
      capabilities: [
        "background_processes",
        "computer_changes",
        "deferred_wakes",
        "read_state_v1",
        "space_limits",
        "window_previews",
      ],
    });
    await commands.close();
  });

  it("keeps the handshake gate open across a transient disconnect", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      expect(commands.supportsMessageFiles()).toBe(true);

      const first = FakeSocket.instances[0]!;
      first.close();
      expect(commands.isConnected()).toBe(false);
      expect(commands.supportsMessageFiles()).toBe(true);

      // The replacement keeps speaking this build's protocol: its hello
      // leaves every handshake-completed gate true.
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      expect(commands.isConnected()).toBe(true);
      expect(commands.supportsMessageFiles()).toBe(true);
      expect(commands.supportsFeatureFlags()).toBe(true);
      expect(commands.supportsVoiceSession()).toBe(true);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("omits the time zone when the browser cannot name one", async () => {
    function brokenDateTimeFormat(): Intl.DateTimeFormat {
      throw new Error("no time zone");
    }
    const dateTimeFormat = vi
      .spyOn(Intl, "DateTimeFormat")
      .mockImplementationOnce(brokenDateTimeFormat);
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    try {
      await commands.subscribe({ onSnapshot: vi.fn() });
      const socket = FakeSocket.instances[0];
      expect(socket?.sent.find((frame) => frame.type === "hello")).not.toHaveProperty("time_zone");
    } finally {
      dateTimeFormat.mockRestore();
      await commands.close();
    }
  });

  it("leaves the sign-in when a refused upgrade closed the socket", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.refuseUpgrade = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const fetchMock = vi.fn(async () => new Response(null, { status: 401 }));
      vi.stubGlobal("fetch", fetchMock);
      const commands = new Commands();
      const onUnauthorized = vi.fn();
      commands.onUnauthorized = onUnauthorized;

      await expect(commands.subscribe({ onSnapshot: vi.fn() })).rejects.toBeInstanceOf(Error);
      await vi.advanceTimersByTimeAsync(2_000);

      expect(fetchMock).toHaveBeenCalled();
      expect(onUnauthorized).toHaveBeenCalledTimes(1);
      expect(FakeSocket.instances).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("refuses a Space that answers another protocol version", async () => {
    FakeSocket.accepts = SERVER_PROTOCOL_VERSION - 1;
    vi.stubGlobal("WebSocket", FakeSocket);
    const handlers: SubscriptionHandlers = { onSnapshot: vi.fn(), onError: vi.fn() };
    const commands = new Commands();

    await expect(commands.subscribe(handlers)).rejects.toBeInstanceOf(Error);
    expect(handlers.onError).toHaveBeenCalledWith(
      expect.objectContaining({ name: "ProtocolError", code: "protocol" }),
    );
    expect(handlers.onSnapshot).not.toHaveBeenCalled();
    await commands.close();
  });

  it("sends this page's build in hello and accepts a newer Space build silently", async () => {
    document.head.insertAdjacentHTML("beforeend", '<meta name="neha-build" content="page-a" />');
    FakeSocket.release = "space-b";
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    try {
      await commands.subscribe({ onSnapshot: vi.fn() });
      const hello = FakeSocket.instances[0]?.sent.find((frame) => frame.type === "hello");
      expect(hello).toMatchObject({ release: "page-a" });
      expect(commands.isConnected()).toBe(true);
    } finally {
      await commands.close();
      document.querySelector('meta[name="neha-build"]')?.remove();
    }
  });

  it("stops for good when the Space refuses this page's protocol", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.outdated = "space-b";
      vi.stubGlobal("WebSocket", FakeSocket);
      const fetchMock = vi.fn(async () => new Response(null, { status: 200 }));
      vi.stubGlobal("fetch", fetchMock);
      const commands = new Commands();
      const onOutdated = vi.fn();
      const onUnauthorized = vi.fn();
      commands.onOutdated = onOutdated;
      commands.onUnauthorized = onUnauthorized;
      const handlers: SubscriptionHandlers = { onSnapshot: vi.fn(), onError: vi.fn() };

      await expect(commands.subscribe(handlers)).rejects.toMatchObject({
        code: "unsupported_version",
        release: "space-b",
      });
      await vi.advanceTimersByTimeAsync(5_000);

      // One notice, no refused-session probe, no reconnect, and no command
      // leaves for a Space that speaks another protocol.
      expect(onOutdated).toHaveBeenCalledTimes(1);
      expect(onOutdated).toHaveBeenCalledWith("space-b");
      expect(onUnauthorized).not.toHaveBeenCalled();
      expect(fetchMock).not.toHaveBeenCalled();
      expect(FakeSocket.instances).toHaveLength(1);
      await expect(commands.command("bot_list")).rejects.toMatchObject({
        code: "unsupported_version",
      });
      // A Space that refused this build's hello never passed the handshake
      // gate, so no unknown command frame leaves and the page keeps its
      // static copy.
      expect(commands.supportsChatSuggestions()).toBe(false);
      expect(commands.supportsChatNextPrompt()).toBe(false);
      await expect(
        commands.command("chat_suggestions", { bot: "b1", locale: "en" }),
      ).rejects.toMatchObject({ code: "unsupported_version" });
      expect(FakeSocket.instances[0]?.sent.some((frame) => frame.type === "command")).toBe(false);
      expect(FakeSocket.instances).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("resumes from a cursor and reports live events", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const handlers: SubscriptionHandlers = {
      onSnapshot: vi.fn(),
      onEvent: vi.fn(),
      onCursor: vi.fn(),
    };
    const commands = new Commands();

    await commands.subscribe(handlers, { cursor: "4" });
    await Promise.resolve();
    const socket = FakeSocket.instances[0]!;
    // The client names its push opt-ins; the Space's protocol hello confirms
    // every other current shape.
    expect(socket.sent.find((frame) => frame.type === "hello")).toMatchObject({
      version: SERVER_PROTOCOL_VERSION,
      time_zone: new Intl.DateTimeFormat().resolvedOptions().timeZone,
      capabilities: [
        "background_processes",
        "computer_changes",
        "deferred_wakes",
        "read_state_v1",
        "space_limits",
        "window_previews",
      ],
    });
    expect(socket.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
      cursor: "4",
    });
    expect(handlers.onSnapshot).toHaveBeenCalledWith([], "5", true);
    expect(handlers.onCursor).toHaveBeenCalledWith("5");

    socket.message({
      type: "event",
      event: {
        seq: "6",
        kind: "neha.message.added",
        version: 1,
        at: "2026-01-01T00:00:00.000Z",
        author: { kind: "user", id: "u1" },
        data: { chat: "h1", text: "hello" },
      },
    });
    await Promise.resolve();
    expect(handlers.onEvent).toHaveBeenCalledWith(
      expect.objectContaining({ seq: "6", kind: "neha.message.added" }),
    );
    expect(handlers.onCursor).toHaveBeenLastCalledWith("6");
    await commands.close();
  });

  it("drops malformed event and snapshot frames before handing them to handlers", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const onSnapshot = vi.fn();
    const onEvent = vi.fn();
    const onCursor = vi.fn();
    const commands = new Commands();

    await commands.subscribe({ onSnapshot, onEvent, onCursor });
    await Promise.resolve();
    const socket = FakeSocket.instances[0]!;
    expect(onSnapshot).toHaveBeenCalledWith([], "5", false);
    onSnapshot.mockClear();

    socket.message({ type: "event", event: { seq: "6" } });
    socket.message({ type: "snapshot", cursor: "7", events: [{ seq: "8" }] });
    expect(onEvent).not.toHaveBeenCalled();
    expect(onSnapshot).not.toHaveBeenCalled();

    socket.message({ type: "snapshot", cursor: "7", events: [] });
    expect(onSnapshot).toHaveBeenCalledWith([], "7", false);
    expect(onCursor).toHaveBeenLastCalledWith("7");
    await commands.close();
  });

  it("reports an ephemeral Computer change without moving the record cursor", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const onComputerChanged = vi.fn();
    const onCursor = vi.fn();
    const onEvent = vi.fn();
    const commands = new Commands();
    commands.onComputerChanged = onComputerChanged;

    await commands.subscribe({ onSnapshot: vi.fn(), onCursor, onEvent });
    await Promise.resolve();
    const socket = FakeSocket.instances[0];
    if (!socket) throw new Error("no Space socket");
    const cursors = onCursor.mock.calls.length;
    socket.message({ type: "computer_changed", computer: "p1" });
    socket.message({ type: "computer_changed", computer: "" });

    expect(onComputerChanged).toHaveBeenCalledTimes(1);
    expect(onComputerChanged).toHaveBeenCalledWith("p1");
    expect(onEvent).not.toHaveBeenCalled();
    expect(onCursor).toHaveBeenCalledTimes(cursors);
    await commands.close();
  });

  it("reports a background-process change without moving the record cursor", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const onBackgroundProcessesChanged = vi.fn();
    const onCursor = vi.fn();
    const onEvent = vi.fn();
    const commands = new Commands();
    commands.onBackgroundProcessesChanged = onBackgroundProcessesChanged;

    await commands.subscribe({ onSnapshot: vi.fn(), onCursor, onEvent });
    await Promise.resolve();
    const socket = FakeSocket.instances[0];
    if (!socket) throw new Error("no Space socket");
    const cursors = onCursor.mock.calls.length;
    socket.message({ type: "background_processes_changed", computer: "p1" });
    socket.message({ type: "background_processes_changed", computer: "" });

    // The wake names the Computer whose list moved; an empty name is no
    // Computer and must not reach a surface.
    expect(onBackgroundProcessesChanged).toHaveBeenCalledTimes(1);
    expect(onBackgroundProcessesChanged).toHaveBeenCalledWith("p1");
    expect(onEvent).not.toHaveBeenCalled();
    expect(onCursor).toHaveBeenCalledTimes(cursors);
    await commands.close();
  });

  it("reports complete window-preview lists, including an empty clear, without a cursor", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const onWindowPreviewsChanged = vi.fn();
    const onCursor = vi.fn();
    const onEvent = vi.fn();
    const commands = new Commands();
    commands.onWindowPreviewsChanged = onWindowPreviewsChanged;

    await commands.subscribe({ onSnapshot: vi.fn(), onCursor, onEvent });
    await Promise.resolve();
    const socket = FakeSocket.instances[0];
    if (!socket) throw new Error("no Space socket");
    const cursors = onCursor.mock.calls.length;
    socket.message({
      type: "window_previews_changed",
      run: "r1",
      window_previews: [
        {
          id: "w1",
          app_name: "Notes",
          window_title: "Inbox",
          state: "acted",
          updated_at: "2026-01-01T00:00:00.000Z",
        },
      ],
    });
    socket.message({ type: "window_previews_changed", run: "r1", window_previews: [] });
    socket.message({ type: "window_previews_changed", run: "", window_previews: [] });
    socket.message({ type: "window_previews_changed", run: "r2", window_previews: {} });

    expect(onWindowPreviewsChanged).toHaveBeenCalledTimes(2);
    expect(onWindowPreviewsChanged).toHaveBeenNthCalledWith(1, "r1", [
      {
        id: "w1",
        app_name: "Notes",
        window_title: "Inbox",
        state: "acted",
        updated_at: "2026-01-01T00:00:00.000Z",
      },
    ]);
    expect(onWindowPreviewsChanged).toHaveBeenNthCalledWith(2, "r1", []);
    expect(onEvent).not.toHaveBeenCalled();
    expect(onCursor).toHaveBeenCalledTimes(cursors);
    await commands.close();
  });

  it("ignores a delayed close from a socket a newer one replaced", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const handlers: SubscriptionHandlers = { onSnapshot: vi.fn() };
    const commands = new Commands();

    await commands.subscribe(handlers, { cursor: "2" });
    await Promise.resolve();
    const first = FakeSocket.instances[0]!;
    first.closeLater();
    await commands.subscribe(handlers, { cursor: "5" });
    await Promise.resolve();
    const second = FakeSocket.instances[1];
    expect(second).toBeDefined();
    first.close();
    expect(second!.readyState).toBe(FakeSocket.OPEN);
    expect(second!.sent.some((frame) => frame.type === "subscribe")).toBe(true);
    await commands.close();
  });

  it("reconnects after an id-less subscription error", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const handlers: SubscriptionHandlers = { onSnapshot: vi.fn(), onError: vi.fn() };
      const commands = new Commands();
      const onBackgroundProcessesChanged = vi.fn();
      commands.onBackgroundProcessesChanged = onBackgroundProcessesChanged;

      await commands.subscribe(handlers, { cursor: "2" });
      await Promise.resolve();
      const first = FakeSocket.instances[0]!;
      first.message({ type: "error", code: "internal", message: "read failed" });

      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      const second = FakeSocket.instances[1];
      expect(second).toBeDefined();
      expect(second!.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "5",
      });
      expect(onBackgroundProcessesChanged).toHaveBeenCalledWith("");
      expect(onBackgroundProcessesChanged).toHaveBeenCalledTimes(1);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("clears an expired cursor and resubscribes from the tail on the same socket", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const onCursorExpired = vi.fn();
      const handlers: SubscriptionHandlers = {
        onSnapshot: vi.fn(),
        onCursorExpired,
        onError: vi.fn(),
      };
      const commands = new Commands();

      await commands.subscribe(handlers, { cursor: "2" });
      await Promise.resolve();
      const socket = FakeSocket.instances[0]!;
      socket.message({ type: "error", code: "cursor_expired", message: "too far behind" });
      await Promise.resolve();

      const subscriptions = socket.sent.filter((frame) => frame.type === "subscribe");
      expect(subscriptions).toHaveLength(2);
      expect(subscriptions[1]).toMatchObject({ tail: true });
      expect(subscriptions[1]).not.toHaveProperty("cursor");
      expect(onCursorExpired).toHaveBeenCalledTimes(1);
      expect(handlers.onError).not.toHaveBeenCalled();
      expect(handlers.onSnapshot).toHaveBeenLastCalledWith([], "5", true);
      expect(socket.readyState).toBe(FakeSocket.OPEN);

      await vi.advanceTimersByTimeAsync(1_000);
      expect(FakeSocket.instances).toHaveLength(1);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the resume refresh pending when cursor expiry is followed by a reconnect", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const onSnapshot = vi.fn();
      const onCursorExpired = vi.fn();
      const commands = new Commands();

      await commands.subscribe({ onSnapshot, onCursorExpired }, { cursor: "2" });
      await Promise.resolve();
      const first = FakeSocket.instances[0]!;
      first.message({ type: "error", code: "cursor_expired", message: "too far behind" });
      // Close before the queued tail Snapshot lands. The reconnect must still
      // treat its own tail Snapshot as resumed so the runtime refreshes once.
      first.close();
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);

      const second = FakeSocket.instances[1];
      expect(second).toBeDefined();
      expect(second!.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        tail: true,
      });
      expect(onCursorExpired).toHaveBeenCalledTimes(1);
      expect(onSnapshot).toHaveBeenCalledTimes(2);
      expect(onSnapshot).toHaveBeenLastCalledWith([], "5", true);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("resubscribes from the last cursor after the socket closes", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const handlers: SubscriptionHandlers = { onSnapshot: vi.fn() };
      const commands = new Commands();

      await commands.subscribe(handlers, { cursor: "2" });
      await Promise.resolve();
      const first = FakeSocket.instances[0]!;
      first.close();
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);

      const second = FakeSocket.instances[1];
      expect(second).toBeDefined();
      expect(second!.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "5",
      });
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not advance the cursor when a resumed snapshot handler throws", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.pages = [{ cursor: "5" }, { cursor: "6" }];
      vi.stubGlobal("WebSocket", FakeSocket);
      let fail = true;
      const onSnapshot = vi.fn((_events: unknown[], cursor: string) => {
        if (cursor === "6" && fail) {
          fail = false;
          throw new Error("snapshot handler failed");
        }
      });
      const onCursor = vi.fn();
      const onError = vi.fn();
      const commands = new Commands();

      await commands.subscribe({ onSnapshot, onCursor, onError }, { cursor: "4" });
      await Promise.resolve();
      await Promise.resolve();
      expect(onCursor).toHaveBeenCalledWith("5");
      expect(onCursor).not.toHaveBeenCalledWith("6");
      expect(onError).toHaveBeenCalledWith(
        expect.objectContaining({ code: "handler_error", message: "snapshot handler failed" }),
      );

      // The reconnect must resume from the last page the handler accepted, and
      // the Space redelivers the page that failed.
      FakeSocket.pages = [{ cursor: "6" }];
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      await settle();
      const second = FakeSocket.instances[1];
      if (!second) throw new Error("no replacement socket");
      expect(second.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "5",
      });
      expect(onSnapshot).toHaveBeenLastCalledWith([], "6", true);
      expect(onCursor).toHaveBeenLastCalledWith("6");
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not advance the cursor when an opening snapshot page throws", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.pages = [{ cursor: "4" }, { cursor: "5" }];
      vi.stubGlobal("WebSocket", FakeSocket);
      let fail = true;
      const onSnapshot = vi.fn((_events: unknown[], cursor: string) => {
        if (cursor === "5" && fail) {
          fail = false;
          throw new Error("opening page failed");
        }
      });
      const onCursor = vi.fn();
      const onError = vi.fn();
      const commands = new Commands();

      await commands.subscribe({ onSnapshot, onCursor, onError });
      await Promise.resolve();
      await Promise.resolve();
      expect(onSnapshot).toHaveBeenNthCalledWith(1, [], "4", false);
      expect(onSnapshot).toHaveBeenNthCalledWith(2, [], "5", false);
      expect(onCursor).toHaveBeenCalledWith("4");
      expect(onCursor).not.toHaveBeenCalledWith("5");
      expect(onError).toHaveBeenCalledWith(
        expect.objectContaining({ code: "handler_error", message: "opening page failed" }),
      );

      FakeSocket.pages = [{ cursor: "5" }];
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      await settle();
      const second = FakeSocket.instances[1];
      if (!second) throw new Error("no replacement socket");
      expect(second.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "4",
      });
      expect(onSnapshot).toHaveBeenLastCalledWith([], "5", true);
      expect(onCursor).toHaveBeenLastCalledWith("5");
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not advance the cursor when a live event handler throws", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      let fail = true;
      const onEvent = vi.fn((event: { seq: string }) => {
        if (event.seq === "6" && fail) {
          fail = false;
          throw new Error("event handler failed");
        }
      });
      const onSnapshot = vi.fn();
      const onCursor = vi.fn();
      const onError = vi.fn();
      const commands = new Commands();
      const event = {
        seq: "6",
        kind: "neha.message.added",
        version: 1,
        at: "2026-01-01T00:00:00.000Z",
        author: { kind: "user", id: "u1" },
        data: { chat: "h1", text: "hello" },
      };

      await commands.subscribe({ onSnapshot, onEvent, onCursor, onError }, { cursor: "2" });
      await Promise.resolve();
      expect(onCursor).toHaveBeenCalledWith("5");
      const first = FakeSocket.instances[0];
      if (!first) throw new Error("no Space socket");
      first.message({ type: "event", event });
      expect(onEvent).toHaveBeenCalledTimes(1);
      expect(onCursor).not.toHaveBeenCalledWith("6");
      expect(onError).toHaveBeenCalledWith(
        expect.objectContaining({ code: "handler_error", message: "event handler failed" }),
      );

      // The reconnect resumes before the failed event and redelivers it.
      FakeSocket.pages = [{ cursor: "6" }];
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      await settle();
      const second = FakeSocket.instances[1];
      if (!second) throw new Error("no replacement socket");
      expect(second.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "5",
      });
      second.message({ type: "event", event });
      expect(onEvent).toHaveBeenCalledTimes(2);
      expect(onCursor).toHaveBeenLastCalledWith("6");

      // Once the handler accepted it, a later reconnect advances past it.
      second.close();
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      const third = FakeSocket.instances[2];
      if (!third) throw new Error("no replacement socket");
      expect(third.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "6",
      });
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops buffered frames while a failed socket is closing", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      FakeSocket.pages = [{ cursor: "5" }];
      vi.stubGlobal("WebSocket", FakeSocket);
      FakeSocket.deferClose = true;
      const onEvent = vi.fn((event: { seq: string }) => {
        if (event.seq === "6") throw new Error("event handler failed");
      });
      const onSnapshot = vi.fn();
      const onCursor = vi.fn();
      const onError = vi.fn();
      const commands = new Commands();
      const failed = {
        seq: "6",
        kind: "neha.message.added",
        version: 1,
        at: "2026-01-01T00:00:00.000Z",
        author: { kind: "user", id: "u1" },
        data: { chat: "h1", text: "failed" },
      };
      const buffered = {
        ...failed,
        seq: "7",
        data: { chat: "h1", text: "buffered while closing" },
      };

      await commands.subscribe({ onSnapshot, onEvent, onCursor, onError }, { cursor: "2" });
      await Promise.resolve();
      expect(onCursor).toHaveBeenCalledWith("5");
      const first = FakeSocket.instances[0];
      if (!first) throw new Error("no Space socket");

      // Frame 6 is rejected; the socket enters CLOSING and the browser has not
      // delivered its close event yet.
      first.message({ type: "event", event: failed });
      expect(onEvent).toHaveBeenCalledTimes(1);
      expect(onError).toHaveBeenCalledTimes(1);
      expect(first.readyState).toBe(FakeSocket.CLOSING);

      // A frame already buffered on the closing socket arrives next. It must
      // not be accepted: the cursor stays before the failed frame and the
      // handler failure count is not reset by it.
      first.message({ type: "event", event: buffered });
      expect(onEvent).toHaveBeenCalledTimes(1);
      expect(onCursor).not.toHaveBeenCalledWith("6");
      expect(onCursor).not.toHaveBeenCalledWith("7");
      expect(onError).toHaveBeenCalledTimes(1);

      // The close arrives; one handler failure backs off 500ms (a handled
      // frame would have reset the backoff to the ordinary 0-500ms jitter),
      // and the reconnect resumes from the last accepted cursor.
      first.finishClose();
      FakeSocket.pages = [{ cursor: "6" }];
      await vi.advanceTimersByTimeAsync(499);
      expect(FakeSocket.instances).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      const second = FakeSocket.instances[1];
      if (!second) throw new Error("no replacement socket");
      expect(second.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "5",
      });

      // The failed frame is redelivered and accepted; only then does the
      // cursor move past it.
      second.message({ type: "event", event: failed });
      expect(onEvent).toHaveBeenCalledTimes(2);
      expect(onCursor).toHaveBeenLastCalledWith("6");
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("backs off consecutive handler failures and resets after a delivered frame", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.pages = [{ cursor: "5" }, { cursor: "6" }];
      vi.stubGlobal("WebSocket", FakeSocket);
      let failingCursor: string | null = "6";
      const onSnapshot = vi.fn((_events: unknown[], cursor: string) => {
        if (cursor === failingCursor) throw new Error("frame failed");
      });
      const onCursor = vi.fn();
      const onError = vi.fn();
      const commands = new Commands();

      await commands.subscribe({ onSnapshot, onCursor, onError }, { cursor: "4" });
      await Promise.resolve();
      await Promise.resolve();
      expect(onError).toHaveBeenCalledTimes(1);
      expect(onCursor).toHaveBeenCalledWith("5");
      expect(onCursor).not.toHaveBeenCalledWith("6");

      // The first handler failure reconnects after 500ms.
      FakeSocket.pages = [{ cursor: "6" }];
      await vi.advanceTimersByTimeAsync(499);
      expect(FakeSocket.instances).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(FakeSocket.instances).toHaveLength(2);

      // The redelivered page fails again: the second backoff is 1000ms.
      expect(onError).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(999);
      expect(FakeSocket.instances).toHaveLength(2);
      failingCursor = null;
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(FakeSocket.instances).toHaveLength(3);
      expect(onCursor).toHaveBeenLastCalledWith("6");

      // After an accepted frame, the next failure starts from the first
      // backoff again rather than continuing the old failure count.
      failingCursor = "7";
      const third = FakeSocket.instances[2];
      if (!third) throw new Error("no replacement socket");
      third.message({ type: "snapshot", cursor: "7", events: [] });
      expect(onError).toHaveBeenCalledTimes(3);
      await vi.advanceTimersByTimeAsync(499);
      expect(FakeSocket.instances).toHaveLength(3);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(FakeSocket.instances).toHaveLength(4);
      expect(
        FakeSocket.instances[3]?.sent.find((frame) => frame.type === "subscribe"),
      ).toMatchObject({ cursor: "6" });
      expect(onCursor).not.toHaveBeenCalledWith("7");
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps ordinary reconnect timing after a handler failure recovers", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      FakeSocket.pages = [{ cursor: "5" }, { cursor: "6" }];
      vi.stubGlobal("WebSocket", FakeSocket);
      let fail = true;
      const onSnapshot = vi.fn((_events: unknown[], cursor: string) => {
        if (cursor === "6" && fail) {
          fail = false;
          throw new Error("frame failed");
        }
      });
      const onError = vi.fn();
      const commands = new Commands();

      await commands.subscribe({ onSnapshot, onError }, { cursor: "4" });
      await Promise.resolve();
      await Promise.resolve();
      expect(FakeSocket.instances).toHaveLength(1);
      FakeSocket.pages = [{ cursor: "6" }];
      await vi.advanceTimersByTimeAsync(500);
      await settle();
      const second = FakeSocket.instances[1];
      if (!second) throw new Error("no replacement socket");
      expect(onError).toHaveBeenCalledTimes(1);

      // The accepted page reset the handler backoff. An ordinary socket loss
      // then reconnects on the normal jittered schedule (0.5 * 500 = 250ms).
      second.close();
      await vi.advanceTimersByTimeAsync(249);
      expect(FakeSocket.instances).toHaveLength(2);
      await vi.advanceTimersByTimeAsync(1);
      await vi.advanceTimersByTimeAsync(0);
      const third = FakeSocket.instances[2];
      if (!third) throw new Error("no replacement socket");
      expect(third.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "6",
      });
      expect(onError).toHaveBeenCalledTimes(1);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("announces disconnection and the renewed connection after a reconnect", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      const changes: boolean[] = [];
      const states: boolean[] = [];
      const removeChanges = commands.addConnectionListener((connected) => changes.push(connected));
      const removeStates = commands.addConnectionListener((connected) => states.push(connected));

      await commands.subscribe({ onSnapshot: vi.fn() });
      expect(commands.isConnected()).toBe(true);
      await Promise.resolve();
      const first = FakeSocket.instances[0]!;
      first.close();
      expect(changes).toEqual([true, false]);
      expect(states).toEqual([true, false]);
      expect(commands.isConnected()).toBe(false);

      // Removing one listener leaves the other active without LIFO ordering constraints.
      removeChanges();
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      expect(changes).toEqual([true, false]);
      expect(states).toEqual([true, false, true]);
      expect(commands.isConnected()).toBe(true);
      removeStates();
      await commands.close();
      expect(states).toEqual([true, false, true]);
      expect(commands.isConnected()).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps every page of the opening snapshot initial", async () => {
    FakeSocket.pages = [{ cursor: "4" }, { cursor: "5" }];
    vi.stubGlobal("WebSocket", FakeSocket);
    const handlers: SubscriptionHandlers = { onSnapshot: vi.fn() };
    const commands = new Commands();

    await commands.subscribe(handlers);
    await Promise.resolve();
    await Promise.resolve();
    expect(handlers.onSnapshot).toHaveBeenNthCalledWith(1, [], "4", false);
    expect(handlers.onSnapshot).toHaveBeenNthCalledWith(2, [], "5", false);
    await commands.close();
  });

  it("starts at the tail when no cursor exists and the Space advertises it", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const handlers: SubscriptionHandlers = {
      onSnapshot: vi.fn(),
    };
    const commands = new Commands();

    await commands.subscribe(handlers);
    await Promise.resolve();
    const socket = FakeSocket.instances[0]!;
    expect(socket.sent.find((frame) => frame.type === "subscribe")).toMatchObject({ tail: true });
    expect(socket.sent.find((frame) => frame.type === "subscribe")).not.toHaveProperty("cursor");
    expect(handlers.onSnapshot).toHaveBeenCalledWith([], "5", false);
    await commands.close();
  });

  it("keeps the old subscription shape when the Space does not advertise tail", async () => {
    FakeSocket.capabilities = [];
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();

    await commands.subscribe({ onSnapshot: vi.fn() });
    await Promise.resolve();
    const socket = FakeSocket.instances[0]!;
    const subscribe = socket.sent.find((frame) => frame.type === "subscribe");
    expect(subscribe).not.toHaveProperty("cursor");
    expect(subscribe).not.toHaveProperty("tail");
    await commands.close();
  });

  it("stops reconnecting once the Space refuses the session", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const handlers: SubscriptionHandlers = { onSnapshot: vi.fn(), onError: vi.fn() };
      const commands = new Commands();
      const refused = vi.fn();
      commands.onUnauthorized = refused;

      await commands.subscribe(handlers);
      await Promise.resolve();
      const socket = FakeSocket.instances[0]!;
      socket.message({
        type: "error",
        code: "unauthorized",
        message: "this session was removed",
      });

      // The page hears once that the session is gone, and no command opens a
      // second socket behind its back.
      expect(refused).toHaveBeenCalledTimes(1);
      await expect(commands.command("user_list")).rejects.toMatchObject({ code: "unauthorized" });
      // An ordinary close resumes a second later; a refused session does not.
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      expect(FakeSocket.instances).toHaveLength(1);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("signals onUpdateAvailable when Hello.release differs from pageRelease and clears on match", async () => {
    const meta = document.createElement("meta");
    meta.name = "neha-build";
    meta.content = "2026.12.1+old";
    document.head.append(meta);
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      FakeSocket.release = "2026.12.1+new";
      const commands = new Commands();
      const updates: Array<string | null> = [];
      commands.onUpdateAvailable = (release) => updates.push(release);

      await commands.subscribe({ onSnapshot: vi.fn() });
      expect(updates).toEqual(["2026.12.1+new"]);

      // A reconnect to a Space serving the same release clears the notice.
      FakeSocket.release = "2026.12.1+old";
      await commands.close();
      await commands.subscribe({ onSnapshot: vi.fn() });
      expect(updates).toEqual(["2026.12.1+new", null]);
      await commands.close();

      // Dev builds with no <meta name="neha-build"> never report an update.
      meta.remove();
      FakeSocket.release = "2026.12.1+new";
      await commands.subscribe({ onSnapshot: vi.fn() });
      expect(updates).toEqual(["2026.12.1+new", null, null]);
      await commands.close();
    } finally {
      FakeSocket.release = null;
      meta.remove();
    }
  });
});

describe("session time zone", () => {
  it("greets the Space with the zone the reader pinned", async () => {
    setTimeZonePreference(pinnedZone());
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    try {
      await commands.subscribe({ onSnapshot: vi.fn() });
      const hello = FakeSocket.instances[0]?.sent.find((frame) => frame.type === "hello");
      expect(hello?.time_zone).toBe(pinnedZone());
    } finally {
      await commands.close();
    }
  });

  it("reconnects silently with the new zone when the reader changes it while idle", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      try {
        await commands.subscribe({ onSnapshot: vi.fn() });
        await settle();
        expect(FakeSocket.instances).toHaveLength(1);

        setTimeZonePreference(pinnedZone());
        await settleTimeZoneRefresh();

        expect(FakeSocket.instances[0]?.readyState).toBe(FakeSocket.CLOSED);
        const second = FakeSocket.instances[1];
        expect(second).toBeDefined();
        expect(second?.sent.find((frame) => frame.type === "hello")).toMatchObject({
          time_zone: pinnedZone(),
        });
        // The replacement resumes the record from where the old socket left it.
        expect(second?.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
          cursor: "5",
        });
        expect(commands.isConnected()).toBe(true);
      } finally {
        await commands.close();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("waits for an in-flight command before refreshing the session zone", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      try {
        await commands.subscribe({ onSnapshot: vi.fn() });
        await settle();
        const first = FakeSocket.instances[0];
        if (!first) throw new Error("no Space socket");
        const answer = commands.command("chat_read", { chat: "c1" });
        await settle();
        const sent = first.sent.find((frame) => frame.type === "command");
        expect(sent).toBeDefined();

        setTimeZonePreference(pinnedZone());
        await settleTimeZoneRefresh();
        // The session stays up while the command is unanswered.
        expect(FakeSocket.instances).toHaveLength(1);
        expect(commands.isConnected()).toBe(true);

        first.message({ type: "confirmed", id: sent?.id, result: [] });
        await settleTimeZoneRefresh();
        await expect(answer).resolves.toEqual([]);
        expect(
          FakeSocket.instances[1]?.sent.find((frame) => frame.type === "hello")?.time_zone,
        ).toBe(pinnedZone());
      } finally {
        await commands.close();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("refreshes after an in-flight command times out", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      try {
        await commands.subscribe({ onSnapshot: vi.fn() });
        await settle();
        const answer = commands.command("chat_read", { chat: "c1" }, 1_000);
        const outcome = answer.then(
          () => null,
          (reason: unknown) => reason,
        );
        await settle();

        setTimeZonePreference(pinnedZone());
        await settleTimeZoneRefresh();
        expect(FakeSocket.instances).toHaveLength(1);

        await vi.advanceTimersByTimeAsync(1_000);
        await settleTimeZoneRefresh();

        await expect(outcome).resolves.toMatchObject({ code: "timeout" });
        const second = FakeSocket.instances[1];
        expect(second).toBeDefined();
        expect(second?.sent.find((frame) => frame.type === "hello")?.time_zone).toBe(pinnedZone());
      } finally {
        await commands.close();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a command waiting on a hello when the zone changes mid-handshake", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.holdHello = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      let answer: Promise<unknown> | null = null;
      FakeSocket.onHelloSent = () => {
        // Only the first greeting: the refresh later sends another hello.
        FakeSocket.onHelloSent = null;
        answer = commands.command("chat_read", { chat: "c1" });
      };
      try {
        const subscribed = commands.subscribe({ onSnapshot: vi.fn() });
        subscribed.catch(() => {});
        await settle();
        const first = FakeSocket.instances[0];
        if (!first) throw new Error("no Space socket");
        if (answer === null) throw new Error("the command did not start");
        const waiting = answer;

        setTimeZonePreference(pinnedZone());
        // The check runs while the command still waits for the greeting: it
        // must not close the socket the command is about to use.
        await settle();
        expect(first.readyState).toBe(FakeSocket.OPEN);
        expect(first.sent.some((frame) => frame.type === "command")).toBe(false);

        // The Space answers the greeting; the command is sent on that socket.
        FakeSocket.holdHello = false;
        first.message({
          type: "hello",
          version: SERVER_PROTOCOL_VERSION,
          capabilities: FakeSocket.capabilities,
        });
        await settle();
        const sent = first.sent.find((frame) => frame.type === "command");
        expect(sent).toBeDefined();
        expect(commands.isConnected()).toBe(true);
        // The zone check waits for the in-flight command instead of dropping it.
        expect(first.readyState).toBe(FakeSocket.OPEN);

        first.message({ type: "confirmed", id: sent?.id, result: [] });
        await expect(waiting).resolves.toEqual([]);
        await settleTimeZoneRefresh();
        const second = FakeSocket.instances[1];
        expect(second).toBeDefined();
        expect(second?.sent.find((frame) => frame.type === "hello")).toMatchObject({
          time_zone: pinnedZone(),
        });
      } finally {
        await commands.close();
      }
    } finally {
      FakeSocket.holdHello = false;
      FakeSocket.onHelloSent = null;
      vi.useRealTimers();
    }
  });

  it("refreshes an idle connection when the zone changed during the hello", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.holdHello = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      try {
        const subscribed = commands.subscribe({ onSnapshot: vi.fn() });
        subscribed.catch(() => {});
        await settle();
        const first = FakeSocket.instances[0];
        if (!first) throw new Error("no Space socket");
        expect(first.sent.some((frame) => frame.type === "hello")).toBe(true);

        setTimeZonePreference(pinnedZone());
        // The change's own check runs while the greeting is unanswered and
        // must leave the socket alone.
        await settle();
        expect(first.readyState).toBe(FakeSocket.OPEN);
        expect(FakeSocket.instances).toHaveLength(1);

        // The greeting now completes with no command in flight: only the
        // handshake's own checkpoint can report the zone change.
        FakeSocket.holdHello = false;
        first.message({
          type: "hello",
          version: SERVER_PROTOCOL_VERSION,
          capabilities: FakeSocket.capabilities,
        });
        await settle();
        await settleTimeZoneRefresh();

        const second = FakeSocket.instances[1];
        expect(second).toBeDefined();
        expect(second?.sent.find((frame) => frame.type === "hello")).toMatchObject({
          time_zone: pinnedZone(),
        });
        expect(commands.isConnected()).toBe(true);
      } finally {
        await commands.close();
      }
    } finally {
      FakeSocket.holdHello = false;
      vi.useRealTimers();
    }
  });

  it("refreshes after a command settles with an error frame", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      try {
        await commands.subscribe({ onSnapshot: vi.fn() });
        await settle();
        const first = FakeSocket.instances[0];
        if (!first) throw new Error("no Space socket");
        const answer = commands.command("chat_read", { chat: "c1" });
        const outcome = answer.then(
          () => null,
          (reason: unknown) => reason,
        );
        await settle();
        const sent = first.sent.find((frame) => frame.type === "command");
        expect(sent).toBeDefined();

        setTimeZonePreference(pinnedZone());
        await settleTimeZoneRefresh();
        // The check saw the command in flight and kept the session up.
        expect(FakeSocket.instances).toHaveLength(1);
        expect(commands.isConnected()).toBe(true);

        first.message({
          type: "error",
          id: sent?.id,
          code: "forbidden",
          message: "not allowed",
        });
        await expect(outcome).resolves.toMatchObject({ code: "forbidden", certain: true });
        await settleTimeZoneRefresh();

        const second = FakeSocket.instances[1];
        expect(second).toBeDefined();
        expect(second?.sent.find((frame) => frame.type === "hello")?.time_zone).toBe(pinnedZone());
      } finally {
        await commands.close();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not reconnect when following the system resolves to the same zone", async () => {
    vi.useFakeTimers();
    try {
      const systemZone = detectBrowserTimeZone();
      if (systemZone === null) throw new Error("the test engine must name a time zone");
      setTimeZonePreference(systemZone);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      try {
        await commands.subscribe({ onSnapshot: vi.fn() });
        await settle();

        setTimeZonePreference("system");
        await settleTimeZoneRefresh();
        expect(FakeSocket.instances).toHaveLength(1);
      } finally {
        await commands.close();
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("answers a zone change after a sign-out and a new session", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      try {
        await commands.subscribe({ onSnapshot: vi.fn() });
        await settle();
        await commands.close();
        await commands.subscribe({ onSnapshot: vi.fn() });
        await settle();
        expect(FakeSocket.instances).toHaveLength(2);

        setTimeZonePreference(pinnedZone());
        await settleTimeZoneRefresh();
        expect(FakeSocket.instances).toHaveLength(3);
        expect(
          FakeSocket.instances[2]?.sent.find((frame) => frame.type === "hello")?.time_zone,
        ).toBe(pinnedZone());
      } finally {
        await commands.close();
      }
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("recovering from an unknown command", () => {
  it("keeps the record subscription and resubscribes after an older Space rejects a command", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.refuseCommand = "attention_list";
      FakeSocket.answerCommands = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const handlers: SubscriptionHandlers = {
        onSnapshot: vi.fn(),
        onEvent: vi.fn(),
      };
      const commands = new Commands();
      await commands.subscribe(handlers);
      await settle();
      const first = FakeSocket.instances[0]!;
      expect(first.sent.some((frame) => frame.type === "subscribe")).toBe(true);

      const rejected = commands
        .command("attention_list", undefined, undefined, undefined, { certainOnFrameError: true })
        .catch((reason: unknown) => reason);
      await settle();
      await expect(rejected).resolves.toMatchObject({ code: "protocol", certain: true });

      // The command frame failed, not the subscription: the follower stays,
      // the close reconnects, and the new socket resumes from the cursor.
      await vi.advanceTimersByTimeAsync(2_000);
      await settle();
      const second = FakeSocket.instances[1];
      expect(second).toBeDefined();
      expect(second!.sent.find((frame) => frame.type === "subscribe")).toMatchObject({
        cursor: "5",
      });
      await settle();
      expect(handlers.onSnapshot).toHaveBeenCalledTimes(2);
      second!.message({
        type: "event",
        event: {
          seq: "6",
          kind: "neha.approval.requested",
          version: 1,
          at: "2026-01-01T00:00:00.000Z",
          author: { kind: "bot", id: "b1" },
          data: { approval: "a1", chat: "c1", run: "r1", bot: "b1", acting: "u1" },
        },
      });
      await settle();
      expect(handlers.onEvent).toHaveBeenCalledWith(
        expect.objectContaining({ seq: "6", kind: "neha.approval.requested" }),
      );

      // The next calibration's legacy read goes over the recovered socket.
      FakeSocket.refuseCommand = null;
      await expect(commands.command("approval_list", {})).resolves.toEqual({});
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("fails only the probe certainly and keeps a concurrent write repeatable", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.refuseCommand = "attention_list";
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      await settle();
      const first = FakeSocket.instances[0]!;

      const write = commands
        .command("bot_sharing", { bot: "b1", access: { kind: "owner_only" } })
        .then(
          (value) => ({ ok: true as const, value }),
          (error) => ({ ok: false as const, error }),
        );
      const probe = commands
        .command("attention_list", undefined, undefined, undefined, { certainOnFrameError: true })
        .then(
          (value) => ({ ok: true as const, value }),
          (error) => ({ ok: false as const, error }),
        );
      await settle();
      const writeFrame = first.sent.find(
        (frame) =>
          frame.type === "command" && (frame.command as { name?: string })?.name === "bot_sharing",
      );
      expect(writeFrame).toBeDefined();

      first.message({ type: "protocol_error", message: "the frame is not valid JSON" });
      await settle();
      await expect(probe).resolves.toMatchObject({
        ok: false,
        error: { code: "protocol", certain: true },
      });
      // The write has not failed certainly: it is still repeatable under its
      // original id, so a caller must not retry it as a safe no-op.
      expect(await Promise.race([write, settle().then(() => "pending")])).toBe("pending");

      await vi.advanceTimersByTimeAsync(2_000);
      await settle();
      const second = FakeSocket.instances[1];
      expect(second).toBeDefined();
      const repeated = second!.sent.find(
        (frame) => frame.type === "command" && frame.id === writeFrame?.id,
      );
      expect(repeated?.command).toEqual(writeFrame?.command);
      second!.message({ type: "confirmed", id: writeFrame?.id, result: {} });
      await settle();
      expect(await write).toEqual({ ok: true, value: {} });
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("command delivery", () => {
  it("knows a command that never left the client was not delivered", async () => {
    // The session closes before it opens, so the command is never dispatched
    // and the failure is certain.
    FakeSocket.failsToOpen = true;
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    await expect(commands.command("provider_list")).rejects.toMatchObject({
      name: "ProtocolError",
      code: "closed",
      certain: true,
    });
    const socket = FakeSocket.instances[0]!;
    expect(socket.sent.some((frame) => frame.type === "command")).toBe(false);
    await commands.close();
  });

  it("marks a dispatched command the client cannot repeat as uncertain", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    const answer = commands.command("chat_read", { chat: "c1" }, 20_000, undefined, {
      idempotent: false,
    });
    const socket = await vi.waitFor(() => {
      const found = FakeSocket.instances[0];
      expect(found?.sent.some((frame) => frame.type === "command")).toBe(true);
      return found!;
    });
    socket.close();
    await expect(answer).rejects.toMatchObject({ code: "closed", certain: false });
    await commands.close();
  });

  it("keeps a command the Space refused certain", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    const answer = commands.command("provider_list");
    const socket = await vi.waitFor(() => {
      const found = FakeSocket.instances[0];
      expect(found?.sent.some((frame) => frame.type === "command")).toBe(true);
      return found!;
    });
    const frame = socket.sent.find((entry) => entry.type === "command");
    socket.message({
      type: "error",
      id: frame?.id,
      code: "forbidden",
      message: "only an Admin reads that",
    });
    await expect(answer).rejects.toMatchObject({ code: "forbidden", certain: true });
    await commands.close();
  });

  it("keeps a command's unauthorized refusal local to that command", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    const refused = vi.fn();
    commands.onUnauthorized = refused;
    const answer = commands.command("user_set_role", { user: "u2", role: "admin" });
    const socket = await vi.waitFor(() => {
      const found = FakeSocket.instances[0];
      expect(found?.sent.some((frame) => frame.type === "command")).toBe(true);
      return found!;
    });
    const frame = socket.sent.find((entry) => entry.type === "command");
    socket.message({
      type: "error",
      id: frame?.id,
      code: "unauthorized",
      message: "invalid credentials",
    });

    await expect(answer).rejects.toMatchObject({ code: "unauthorized", certain: true });
    expect(refused).not.toHaveBeenCalled();
    await commands.close();
  });
});

describe("connections lost in flight", () => {
  it("resends an idempotent command with its original id and arguments after hello", async () => {
    vi.useFakeTimers();
    try {
      // Full jitter is deterministic here: the first retry lands at 250ms.
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;

      const answer = commands.command("chat_read", { chat: "c1" });
      await settle();
      const sent = first.sent.find((frame) => frame.type === "command");
      expect(sent).toMatchObject({
        command: { name: "chat_read", args: { chat: "c1" } },
      });

      first.close();
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      const second = FakeSocket.instances[1]!;
      const resent = second.sent.find((frame) => frame.type === "command");
      expect(resent).toEqual(sent);
      // The new subscription must exist before a resent command can emit
      // events, or the Space would send them where nobody reads.
      const subscribeAt = second.sent.findIndex((frame) => frame.type === "subscribe");
      const commandAt = second.sent.findIndex((frame) => frame.type === "command");
      expect(subscribeAt).toBeGreaterThanOrEqual(0);
      expect(subscribeAt).toBeLessThan(commandAt);

      second.message({ type: "confirmed", id: sent?.id, result: [] });
      await expect(answer).resolves.toEqual([]);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("resends the exact frame bytes even when the caller reuses its arguments object", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;
      const args = { chat: "c1" };

      const answer = commands.command("chat_read", args);
      await settle();
      const sentAt = first.sent.findIndex((frame) => frame.type === "command");
      const sent = first.sent[sentAt];
      const sentRaw = first.sentRaw[sentAt];
      expect(sent).toMatchObject({ command: { name: "chat_read", args: { chat: "c1" } } });

      // The caller reuses its object after dispatch; the pending command keeps
      // the bytes it was dispatched with.
      args.chat = "mutated";
      first.close();
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      const second = FakeSocket.instances[1]!;
      const resentAt = second.sent.findIndex((frame) => frame.type === "command");
      expect(second.sentRaw[resentAt]).toBe(sentRaw);
      expect(second.sent[resentAt]).toMatchObject({
        command: { name: "chat_read", args: { chat: "c1" } },
      });

      second.message({ type: "confirmed", id: sent?.id, result: [] });
      await expect(answer).resolves.toEqual([]);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("rejects a command whose first write throws and never replays it", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;
      FakeSocket.failCommandSends = true;

      const answer = commands.command("chat_read", { chat: "c1" });
      const outcome = answer.then(
        () => null,
        (reason: unknown) => reason,
      );
      await settle();
      // The write threw before the command left, so its failure is certain.
      expect(await outcome).toMatchObject({ code: "closed", certain: true });

      // The failed command left no pending entry, so the reconnect after the
      // write recovers repeats nothing.
      FakeSocket.failCommandSends = false;
      first.close();
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      expect(FakeSocket.instances).toHaveLength(2);
      expect(FakeSocket.instances[1]?.sent.some((frame) => frame.type === "command")).toBe(false);
      await commands.close();
    } finally {
      FakeSocket.failCommandSends = false;
      vi.useRealTimers();
    }
  });

  it("ends a resumed session when replaying a command throws and retries it next time", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;
      const answer = commands.command("chat_read", { chat: "c1" });
      const outcome = answer.then(
        (value) => value,
        (reason: unknown) => reason,
      );
      await settle();
      const sent = first.sent.find((frame) => frame.type === "command");

      // The next socket accepts the subscription but refuses the repeated
      // command, as a socket closing during the handoff would.
      FakeSocket.failCommandSends = true;
      first.close();
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      expect(FakeSocket.instances).toHaveLength(2);
      // The lost hello did not mark the session connected; the close scheduled
      // the next attempt.
      expect(commands.isConnected()).toBe(false);

      FakeSocket.failCommandSends = false;
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      const third = FakeSocket.instances[2]!;
      const resent = third.sent.find((frame) => frame.type === "command");
      expect(resent).toEqual(sent);
      third.message({ type: "confirmed", id: sent?.id, result: [] });
      await expect(outcome).resolves.toEqual([]);
      await commands.close();
    } finally {
      FakeSocket.failCommandSends = false;
      vi.useRealTimers();
    }
  });

  it("keeps an idempotent command's original timeout across the reconnect", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;

      const answer = commands.command("chat_read", { chat: "c1" }, 1_000);
      let settled = false;
      void answer.then(
        () => (settled = true),
        () => (settled = true),
      );
      await settle();
      first.close();
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      expect(FakeSocket.instances).toHaveLength(2);
      expect(FakeSocket.instances[1]?.sent.some((frame) => frame.type === "command")).toBe(true);

      // The resend did not restart the clock: the command still expires one
      // second after it was first dispatched.
      await vi.advanceTimersByTimeAsync(749);
      expect(settled).toBe(false);
      await vi.advanceTimersByTimeAsync(1);
      await expect(answer).rejects.toMatchObject({ code: "timeout", certain: false });
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not resend a command whose original timeout expired while disconnected", async () => {
    vi.useFakeTimers();
    try {
      // The retry waits 500ms, past the command's 200ms budget.
      vi.spyOn(Math, "random").mockReturnValue(1);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;

      const answer = commands.command("chat_read", { chat: "c1" }, 200);
      const outcome = answer.then(
        () => null,
        (reason: unknown) => reason,
      );
      await settle();
      expect(first.sent.some((frame) => frame.type === "command")).toBe(true);

      first.close();
      await vi.advanceTimersByTimeAsync(200);
      expect(await outcome).toMatchObject({ code: "timeout", certain: false });

      // The reconnect lands later, and the expired command is not in its queue.
      await vi.advanceTimersByTimeAsync(300);
      await settle();
      const second = FakeSocket.instances[1]!;
      expect(second.sent.some((frame) => frame.type === "command")).toBe(false);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("fails a non-idempotent command as uncertain and never resends it", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;

      const answer = commands.command("chat_read", { chat: "c1" }, 20_000, undefined, {
        idempotent: false,
      });
      const outcome = answer.then(
        () => null,
        (reason: unknown) => reason,
      );
      await settle();
      expect(first.sent.some((frame) => frame.type === "command")).toBe(true);

      first.close();
      expect(await outcome).toMatchObject({ code: "closed", certain: false });
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      const second = FakeSocket.instances[1]!;
      expect(second.sent.some((frame) => frame.type === "command")).toBe(false);
      expect(second.sent.some((frame) => frame.type === "subscribe")).toBe(true);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("fails a command waiting on a hello the closing socket never answered", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.holdHello = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      let answer: Promise<unknown> | null = null;
      FakeSocket.onHelloSent = () => {
        // The socket is OPEN but the Space has not answered hello; a command
        // called now must not hang when this socket closes.
        answer = commands.command("bot_list");
      };
      const subscribed = commands.subscribe({ onSnapshot: vi.fn() });
      subscribed.catch(() => {});
      await settle();
      const socket = FakeSocket.instances[0]!;
      expect(socket.sent.some((frame) => frame.type === "hello")).toBe(true);
      const waiting = answer;
      if (waiting === null) throw new Error("the command did not start");

      socket.close();
      await expect(waiting).rejects.toMatchObject({ code: "closed", certain: true });
      await expect(subscribed).rejects.toBeInstanceOf(Error);
      await commands.close();
    } finally {
      FakeSocket.holdHello = false;
      FakeSocket.onHelloSent = null;
      vi.useRealTimers();
    }
  });

  it("backs off exponentially and probes the session once per scheduled attempt", async () => {
    vi.useFakeTimers();
    try {
      // With the jitter pinned high, each attempt waits its full base delay.
      vi.spyOn(Math, "random").mockReturnValue(1);
      FakeSocket.failsToOpen = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const fetchMock = vi.fn(async () => new Response(null, { status: 200 }));
      vi.stubGlobal("fetch", fetchMock);
      const commands = new Commands();
      await expect(commands.subscribe({ onSnapshot: vi.fn() })).rejects.toBeInstanceOf(Error);

      // The first attempt is short, and the session probe rides it instead of
      // firing on the close itself.
      expect(fetchMock).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(499);
      await settle();
      expect(FakeSocket.instances).toHaveLength(1);
      expect(fetchMock).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(fetchMock).toHaveBeenCalledTimes(1);
      expect(FakeSocket.instances).toHaveLength(2);

      // Each further failure doubles the wait: 1s, 2s, 4s, 8s, 16s.
      for (let step = 0; step < 5; step += 1) {
        const wait = 1_000 * 2 ** step;
        const attempts = FakeSocket.instances.length;
        await vi.advanceTimersByTimeAsync(wait - 1);
        await settle();
        expect(FakeSocket.instances).toHaveLength(attempts);
        expect(fetchMock).toHaveBeenCalledTimes(attempts - 1);
        await vi.advanceTimersByTimeAsync(1);
        await settle();
        expect(FakeSocket.instances).toHaveLength(attempts + 1);
        expect(fetchMock).toHaveBeenCalledTimes(attempts);
      }

      // The next base would be 32s; the cap holds it at 30s for every attempt.
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const attempts = FakeSocket.instances.length;
        await vi.advanceTimersByTimeAsync(29_999);
        await settle();
        expect(FakeSocket.instances).toHaveLength(attempts);
        await vi.advanceTimersByTimeAsync(1);
        await settle();
        expect(FakeSocket.instances).toHaveLength(attempts + 1);
        expect(fetchMock).toHaveBeenCalledTimes(attempts);
      }
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("queues idempotent commands called during a reconnect window without bypassing backoff", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0];
      if (!first) throw new Error("expected initial socket");

      // Drop the socket and schedule a 250ms reconnect.
      first.close();
      const args = { chat: "c1" };
      const answer = commands.command("chat_read", args);
      // Caller mutation after calling command() must not alter queued bytes.
      args.chat = "mutated";

      // The queued command respects the backoff timer instead of opening a
      // second socket immediately.
      await vi.advanceTimersByTimeAsync(249);
      expect(FakeSocket.instances).toHaveLength(1);

      await vi.advanceTimersByTimeAsync(1);
      await settle();
      const second = FakeSocket.instances[1];
      if (!second) throw new Error("expected replacement socket");
      const subscribeAt = second.sent.findIndex((frame) => frame.type === "subscribe");
      const commandAt = second.sent.findIndex((frame) => frame.type === "command");
      expect(subscribeAt).toBeGreaterThanOrEqual(0);
      expect(commandAt).toBeGreaterThan(subscribeAt);
      const sent = second.sent[commandAt];
      expect(sent).toMatchObject({ command: { name: "chat_read", args: { chat: "c1" } } });

      second.message({ type: "confirmed", id: sent?.id, result: ["ok"] });
      await expect(answer).resolves.toEqual(["ok"]);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("carries a queued idempotent command across a failed reconnect socket to the next one", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0];
      if (!first) throw new Error("expected initial socket");

      // Socket #2 will open and hold hello, then close before greeting.
      FakeSocket.holdHello = true;
      first.close();
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      const second = FakeSocket.instances[1];
      if (!second) throw new Error("expected second socket");
      expect(second.sent.some((frame) => frame.type === "hello")).toBe(true);

      // An idempotent command called while the reconnect socket is still
      // awaiting hello queues and survives Socket #2 closing.
      const answer = commands.command("chat_read", { chat: "c1" });
      FakeSocket.holdHello = false;
      const fetchMock = vi.fn(async () => new Response(null, { status: 200 }));
      vi.stubGlobal("fetch", fetchMock);
      second.close();

      await vi.advanceTimersByTimeAsync(500);
      await settle();
      const third = FakeSocket.instances[2];
      if (!third) throw new Error("expected third socket");
      const sent = third.sent.find((frame) => frame.type === "command");
      expect(sent).toMatchObject({ command: { name: "chat_read", args: { chat: "c1" } } });

      third.message({ type: "confirmed", id: sent?.id, result: [] });
      await expect(answer).resolves.toEqual([]);
      await commands.close();
    } finally {
      FakeSocket.holdHello = false;
      vi.useRealTimers();
    }
  });

  it("clears an earlier long backoff timer when a new connection greets", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(1);
      FakeSocket.failsToOpen = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const fetchMock = vi.fn(async () => new Response(null, { status: 200 }));
      vi.stubGlobal("fetch", fetchMock);
      const commands = new Commands();

      // Build up backoff: initial failure schedules 500ms, next schedules 1s,
      // next schedules 2s.
      await expect(commands.subscribe({ onSnapshot: vi.fn() })).rejects.toBeInstanceOf(Error);
      await vi.advanceTimersByTimeAsync(500);
      await settle();
      await vi.advanceTimersByTimeAsync(1_000);
      await settle();
      // A 2_000ms backoff timer is now pending.

      // A direct subscribe recovers the session and must clear that 2_000ms timer.
      FakeSocket.failsToOpen = false;
      await commands.subscribe({ onSnapshot: vi.fn() });
      const live = FakeSocket.instances[FakeSocket.instances.length - 1];
      if (!live) throw new Error("expected recovered socket");

      // A fresh disconnect must reconnect in the 0-500ms window, not wait 2s.
      vi.spyOn(Math, "random").mockReturnValue(0.5);
      live.close();
      const countAtClose = FakeSocket.instances.length;
      await vi.advanceTimersByTimeAsync(250);
      await settle();
      expect(FakeSocket.instances).toHaveLength(countAtClose + 1);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("refuses to mark connected when the socket is no longer OPEN after hello", async () => {
    vi.useFakeTimers();
    try {
      FakeSocket.closeAfterHello = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();

      await expect(commands.subscribe({ onSnapshot: vi.fn() })).rejects.toMatchObject({
        code: "closed",
      });
      expect(commands.isConnected()).toBe(false);
      await commands.close();
    } finally {
      FakeSocket.closeAfterHello = false;
      vi.useRealTimers();
    }
  });

  it("preserves the session probe when error precedes async close with 0ms jitter", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0);
      vi.stubGlobal("WebSocket", FakeSocket);
      const fetchMock = vi.fn(async () => new Response(null, { status: 401 }));
      vi.stubGlobal("fetch", fetchMock);
      const commands = new Commands();
      const onUnauthorized = vi.fn();
      commands.onUnauthorized = onUnauthorized;

      // Connect once, then drop so reconnect drives the next attempt.
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0];
      if (!first) throw new Error("expected initial socket");
      FakeSocket.asyncRefuseUpgrade = true;
      first.close();

      // Advance past the 0ms reconnect and the 10ms async close delay.
      await vi.advanceTimersByTimeAsync(50);
      await settle();

      expect(fetchMock).toHaveBeenCalledTimes(1);
      expect(onUnauthorized).toHaveBeenCalledTimes(1);
      // Only the initial socket and the single failed reconnect attempt ran;
      // no premature 0ms socket overwrote it before close fired.
      expect(FakeSocket.instances).toHaveLength(2);
      await commands.close();
    } finally {
      FakeSocket.asyncRefuseUpgrade = false;
      vi.useRealTimers();
    }
  });

  it("does not reconnect when the only pending command expired before the timer fired", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(1);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      const answer = commands.command("chat_read", { chat: "c1" }, 200);
      const outcome = answer.then(
        () => null,
        (reason: unknown) => reason,
      );
      await settle();
      const first = FakeSocket.instances[0];
      if (!first) throw new Error("expected initial socket");

      // Close schedules a 500ms reconnect only because of this pending command.
      first.close();
      await vi.advanceTimersByTimeAsync(200);
      expect(await outcome).toMatchObject({ code: "timeout", certain: false });

      // When the 500ms timer fires with no subscription and no pending command,
      // no useless replacement socket opens.
      await vi.advanceTimersByTimeAsync(500);
      await settle();
      expect(FakeSocket.instances).toHaveLength(1);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });
});

function setVisibility(state: "visible" | "hidden"): () => void {
  const previous = Object.getOwnPropertyDescriptor(document, "visibilityState");
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => state,
  });
  return () => {
    if (previous) Object.defineProperty(document, "visibilityState", previous);
    else Reflect.deleteProperty(document, "visibilityState");
  };
}

describe("weak-network connection recovery", () => {
  it("bounds the refused-session probe at six seconds and keeps reconnecting", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0);
      FakeSocket.refuseUpgrade = true;
      vi.stubGlobal("WebSocket", FakeSocket);
      let probeSignal: AbortSignal | null | undefined;
      const fetchMock = vi.fn((_path: string, init?: RequestInit) => {
        probeSignal = init?.signal;
        return new Promise<Response>(() => {});
      });
      vi.stubGlobal("fetch", fetchMock);
      const commands = new Commands();
      await expect(commands.subscribe({ onSnapshot: vi.fn() })).rejects.toBeInstanceOf(Error);
      await vi.advanceTimersByTimeAsync(0);
      expect(fetchMock).toHaveBeenCalledTimes(1);
      expect(commands.isConnected()).toBe(false);
      expect(FakeSocket.instances).toHaveLength(1);

      // The Space recovers while the probe is still hanging: after six seconds
      // the probe aborts and the scheduled reconnect builds a new socket.
      FakeSocket.refuseUpgrade = false;
      await vi.advanceTimersByTimeAsync(PROBE_TIMEOUT_MS - 1);
      expect(probeSignal?.aborted).toBe(false);
      expect(FakeSocket.instances).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(probeSignal?.aborted).toBe(true);
      expect(FakeSocket.instances).toHaveLength(2);
      expect(commands.isConnected()).toBe(true);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("wakes a backoff on the offline-to-online edge only, and once per edge", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(1);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;
      first.close();
      expect(commands.isConnected()).toBe(false);
      expect(FakeSocket.instances).toHaveLength(1);

      // An online event with no preceding offline edge is not a wake.
      window.dispatchEvent(new Event("online"));
      expect(FakeSocket.instances).toHaveLength(1);

      window.dispatchEvent(new Event("offline"));
      window.dispatchEvent(new Event("online"));
      // The 500ms backoff was cancelled and the replacement socket opened at once.
      expect(FakeSocket.instances).toHaveLength(2);
      await settle();
      expect(commands.isConnected()).toBe(true);

      // A repeated online edge while connected does not build another socket.
      window.dispatchEvent(new Event("online"));
      expect(FakeSocket.instances).toHaveLength(2);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("wakes a backoff when the page returns after at least five seconds hidden", async () => {
    vi.useFakeTimers();
    let restore = () => {};
    try {
      vi.spyOn(Math, "random").mockReturnValue(1);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;

      restore = setVisibility("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      first.close();
      // The backoff timer is still waiting: the visibility return before five
      // seconds is ignored, then the six-second return cancels it.
      vi.setSystemTime(Date.now() + VISIBILITY_AWAY_MS - 1);
      restore();
      restore = setVisibility("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      expect(FakeSocket.instances).toHaveLength(1);

      restore();
      restore = setVisibility("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      vi.setSystemTime(Date.now() + VISIBILITY_AWAY_MS + 1);
      restore();
      restore = setVisibility("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      expect(FakeSocket.instances).toHaveLength(2);
      await settle();
      expect(commands.isConnected()).toBe(true);
      await commands.close();
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("rebuilds a socket silent past a heartbeat period that receives no frame within fifteen seconds of returning to the foreground", async () => {
    vi.useFakeTimers();
    let restore = () => {};
    try {
      vi.spyOn(Math, "random").mockReturnValue(0);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;

      // The socket has already been silent past a full server heartbeat period:
      // the foreground check gives it the short fifteen-second grace.
      await vi.advanceTimersByTimeAsync(SERVER_HEARTBEAT_MS + 5_000);
      restore = setVisibility("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      vi.setSystemTime(Date.now() + VISIBILITY_AWAY_MS + 1);
      restore();
      restore = setVisibility("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(FOREGROUND_FRAME_GRACE_MS - 1);
      expect(FakeSocket.instances).toHaveLength(1);
      // A heartbeat within the grace window keeps this socket.
      first.message({ type: "heartbeat" });
      await vi.advanceTimersByTimeAsync(FOREGROUND_FRAME_GRACE_MS);
      expect(FakeSocket.instances).toHaveLength(1);

      // The next foreground return after a long absence gets no frame: the
      // half-open socket closes and is replaced at once.
      restore();
      restore = setVisibility("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      vi.setSystemTime(Date.now() + SERVER_HEARTBEAT_MS + VISIBILITY_AWAY_MS + 1);
      restore();
      restore = setVisibility("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(FOREGROUND_FRAME_GRACE_MS);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(first.readyState).toBe(FakeSocket.CLOSED);
      expect(FakeSocket.instances).toHaveLength(2);
      expect(commands.isConnected()).toBe(true);
      await commands.close();
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("keeps a healthy idle socket when the next heartbeat arrives on the normal schedule after a six-second absence", async () => {
    vi.useFakeTimers();
    let restore = () => {};
    try {
      vi.spyOn(Math, "random").mockReturnValue(0);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;
      // A heartbeat at t=0, away for six seconds, back at t=6.
      first.message({ type: "heartbeat" });
      restore = setVisibility("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(VISIBILITY_AWAY_MS + 1_000);
      restore();
      restore = setVisibility("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      // The next server heartbeat arrives on its normal 30-second schedule.
      await vi.advanceTimersByTimeAsync(SERVER_HEARTBEAT_MS - VISIBILITY_AWAY_MS - 1_000);
      first.message({ type: "heartbeat" });
      // Past the old fifteen-second grace (which would have fired at t=22) and
      // past the adjusted deadline (t=45): the socket stays healthy.
      await vi.advanceTimersByTimeAsync(FOREGROUND_FRAME_GRACE_MS + 1);
      expect(first.readyState).toBe(FakeSocket.OPEN);
      expect(FakeSocket.instances).toHaveLength(1);
      expect(commands.isConnected()).toBe(true);
      await commands.close();
    } finally {
      restore();
      vi.useRealTimers();
    }
  });

  it("rebuilds an OPEN half-open socket on Retry before the stale threshold, even while the old close is pending", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0);
      vi.stubGlobal("WebSocket", FakeSocket);
      FakeSocket.deferClose = true;
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;
      await vi.advanceTimersByTimeAsync(25_000);
      expect(commands.isConnected()).toBe(true);

      commands.reconnectNow();
      expect(first.readyState).toBe(FakeSocket.CLOSING);
      expect(commands.isConnected()).toBe(false);
      await vi.advanceTimersByTimeAsync(0);
      await settle();
      expect(FakeSocket.instances).toHaveLength(2);
      expect(commands.isConnected()).toBe(true);

      // The old socket's late close must not disturb the replacement.
      first.finishClose();
      await settle();
      expect(FakeSocket.instances).toHaveLength(2);
      expect(commands.isConnected()).toBe(true);
      FakeSocket.deferClose = false;
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("rebuilds an OPEN half-open socket on the offline-to-online edge before the stale threshold", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;
      await vi.advanceTimersByTimeAsync(25_000);
      expect(commands.isConnected()).toBe(true);

      window.dispatchEvent(new Event("offline"));
      window.dispatchEvent(new Event("online"));
      expect(first.readyState).toBe(FakeSocket.CLOSED);
      expect(commands.isConnected()).toBe(false);
      await vi.advanceTimersByTimeAsync(0);
      await settle();
      expect(FakeSocket.instances).toHaveLength(2);
      expect(commands.isConnected()).toBe(true);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("treats seventy-five silent seconds as a zombie socket and rebuilds it", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(0);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      const first = FakeSocket.instances[0]!;

      await vi.advanceTimersByTimeAsync(60_000);
      first.message({ type: "heartbeat" });
      await vi.advanceTimersByTimeAsync(HEARTBEAT_STALE_MS - 1);
      expect(FakeSocket.instances).toHaveLength(1);
      expect(first.readyState).toBe(FakeSocket.OPEN);
      await vi.advanceTimersByTimeAsync(1);
      await vi.advanceTimersByTimeAsync(1);
      await settle();
      expect(first.readyState).toBe(FakeSocket.CLOSED);
      expect(FakeSocket.instances).toHaveLength(2);
      expect(commands.isConnected()).toBe(true);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("cancels a reconnect backoff immediately when the reader presses Retry", async () => {
    vi.useFakeTimers();
    try {
      vi.spyOn(Math, "random").mockReturnValue(1);
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      await commands.subscribe({ onSnapshot: vi.fn() });
      FakeSocket.instances[0]!.close();
      expect(FakeSocket.instances).toHaveLength(1);
      commands.reconnectNow();
      expect(FakeSocket.instances).toHaveLength(2);
      await settle();
      expect(commands.isConnected()).toBe(true);
      await commands.close();
    } finally {
      vi.useRealTimers();
    }
  });
});
