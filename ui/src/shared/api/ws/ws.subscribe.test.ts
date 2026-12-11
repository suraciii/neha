import { afterEach, describe, expect, it, vi } from "vitest";
import { PROTOCOL_VERSION } from "../wire";
import { Commands, type SubscriptionHandlers } from "./ws";

type Listener = (event: { data?: string }) => void;

// The protocol version the Space speaks, as `PROTOCOL_VERSION` in
// `crates/neha/src/surface.rs` states it. The fake Space refuses a hello that
// greets with any other version, so a stale browser version fails these tests.
const SERVER_PROTOCOL_VERSION = PROTOCOL_VERSION;

class FakeSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSED = 3;
  static instances: FakeSocket[] = [];
  static pages: Array<{ cursor: string }> = [{ cursor: "5" }];
  // The version the fake Space speaks; a test sets another to model a Space
  // that is not the one this client expects.
  static accepts = SERVER_PROTOCOL_VERSION;
  // A socket that closes before it ever opens, so no session is established.
  static failsToOpen = false;
  // A test sets this to model an upgrade the Space refuses with HTTP 401: the
  // browser never sees the protocol, only a socket that closes.
  static refuseUpgrade = false;
  // The client build the Space serves; null answers no release.
  static release: string | null = null;
  // The subscription capabilities the fake Space advertises.
  static capabilities: string[] = ["subscribe_tail"];
  // When set, the Space refuses this page's protocol and names its own build.
  static outdated: string | null = null;

  readyState = FakeSocket.CONNECTING;
  readonly sent: Array<Record<string, unknown>> = [];
  private listeners = new Map<string, Set<Listener>>();

  constructor() {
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
    this.sent.push(frame);
    if (frame.type === "hello") {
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
          version: FakeSocket.accepts,
          capabilities: FakeSocket.capabilities,
          ...(FakeSocket.release === null ? {} : { release: FakeSocket.release }),
        });
      });
    }
    if (frame.type === "subscribe") {
      for (const page of FakeSocket.pages) {
        queueMicrotask(() => this.message({ type: "snapshot", cursor: page.cursor, events: [] }));
      }
    }
  }

  closeLater() {
    this.readyState = 2;
  }

  close() {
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

afterEach(() => {
  vi.unstubAllGlobals();
  FakeSocket.instances = [];
  FakeSocket.pages = [{ cursor: "5" }];
  FakeSocket.accepts = SERVER_PROTOCOL_VERSION;
  FakeSocket.failsToOpen = false;
  FakeSocket.refuseUpgrade = false;
  FakeSocket.release = null;
  FakeSocket.capabilities = ["subscribe_tail"];
  FakeSocket.outdated = null;
  document.querySelector('meta[name="neha-build"]')?.remove();
});

describe("record subscription", () => {
  it("greets the Space with the protocol version it speaks", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const handlers: SubscriptionHandlers = { onSnapshot: vi.fn() };
    const commands = new Commands();

    expect(commands.supportsStandingWork()).toBe(false);
    await commands.subscribe(handlers);
    const socket = FakeSocket.instances[0];
    if (!socket) throw new Error("no Space socket");
    expect(PROTOCOL_VERSION).toBe(SERVER_PROTOCOL_VERSION);
    expect(commands.supportsStandingWork()).toBe(true);
    expect(socket.sent.find((frame) => frame.type === "hello")).toEqual({
      type: "hello",
      version: SERVER_PROTOCOL_VERSION,
      time_zone: new Intl.DateTimeFormat().resolvedOptions().timeZone,
      capabilities: [
        "memory",
        "compaction",
        "plan",
        "thinking",
        "bot_picture",
        "bot_picture_update",
        "bot_response",
        "bot_management",
        "bot_instructions",
        "vault",
        "vault_update",
        "vault_structured",
        "page",
        "question",
        "expiry",
        "notification_mute",
        "in_flight_mode",
        "approval_mode",
        "primary_bot",
        "presence",
        "standing_work",
        "computer_changes",
        "model_metadata",
        "model_metadata_fields",
        "model_pricing",
        "provider_management",
        "cursor_expiry",
      ],
    });
    await commands.close();
  });

  it("omits the time zone when the browser cannot name one", async () => {
    const dateTimeFormat = vi.spyOn(Intl, "DateTimeFormat").mockImplementationOnce(() => {
      throw new Error("no time zone");
    });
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

  it("sends this page's build and reports the build the Space serves", async () => {
    document.head.insertAdjacentHTML("beforeend", '<meta name="neha-build" content="page-a" />');
    FakeSocket.release = "space-b";
    vi.stubGlobal("WebSocket", FakeSocket);
    const onHello = vi.fn();
    const commands = new Commands();
    commands.onHello = onHello;
    try {
      await commands.subscribe({ onSnapshot: vi.fn() });
      const hello = FakeSocket.instances[0]?.sent.find((frame) => frame.type === "hello");
      expect(hello).toMatchObject({ release: "page-a" });
      expect(onHello).toHaveBeenCalledWith("space-b");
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
    // The client declares the Presentation kinds it reads, so the Space sends
    // it the memory, compaction, plan, Vault, Vault update, and Page events,
    // and that it reads the recorded thinking shape; an older client that
    // stays silent receives the shape written before the mapping existed.
    expect(socket.sent.find((frame) => frame.type === "hello")).toMatchObject({
      version: SERVER_PROTOCOL_VERSION,
      time_zone: new Intl.DateTimeFormat().resolvedOptions().timeZone,
      capabilities: [
        "memory",
        "compaction",
        "plan",
        "thinking",
        "bot_picture",
        "bot_picture_update",
        "bot_response",
        "bot_management",
        "bot_instructions",
        "vault",
        "vault_update",
        "vault_structured",
        "page",
        "question",
        "expiry",
        "notification_mute",
        "in_flight_mode",
        "approval_mode",
        "primary_bot",
        "presence",
        "standing_work",
        "computer_changes",
        "model_metadata",
        "model_metadata_fields",
        "model_pricing",
        "provider_management",
        "cursor_expiry",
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

  it("announces disconnection and the renewed connection after a reconnect", async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal("WebSocket", FakeSocket);
      const commands = new Commands();
      const changes: boolean[] = [];
      commands.onConnectionChange = (connected) => changes.push(connected);

      await commands.subscribe({ onSnapshot: vi.fn() });
      await Promise.resolve();
      const first = FakeSocket.instances[0]!;
      first.close();
      expect(changes).toEqual([true, false]);

      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
      expect(changes).toEqual([true, false, true]);
      await commands.close();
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

  it("marks a dispatched command whose answer never came as uncertain", async () => {
    vi.stubGlobal("WebSocket", FakeSocket);
    const commands = new Commands();
    const answer = commands.command("provider_list");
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
