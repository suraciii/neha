import RFB from "@novnc/novnc";

import type { ControlEvent } from "./input";

// What the panel shows about one screen.
export type ScreenState = "starting" | "live" | "failed" | "closed";

// The stage the Space reports while a screen has no picture yet: waking its
// Computer, starting that Computer's desktop, or pulling the runtime image the
// desktop first needs. An older Space reports none of these, so a phase is only
// ever an extra detail about the wait.
export type ScreenPhase = "waking" | "starting_desktop" | "pulling_image";

const SCREEN_PHASES: readonly ScreenPhase[] = ["waking", "starting_desktop", "pulling_image"];

function screenPhase(value: unknown): ScreenPhase | null {
  return typeof value === "string" && (SCREEN_PHASES as readonly string[]).includes(value)
    ? (value as ScreenPhase)
    : null;
}

// The desktop a screen runs, as the Space names it. A client that does not
// know the name treats it as unknown rather than guessing the shortcuts.
export type ScreenOs = "linux" | "macos" | "windows";

// What the Space and the Computer on the other end can do with input. An
// older Space sends no capabilities frame at all, so the panel keeps the
// conservative defaults: no text typing and no horizontal wheel.
export interface ScreenCapabilities {
  text: boolean;
  wheel_x: boolean;
  vault_fill: boolean;
  os: ScreenOs | null;
}

function screenCapabilities(frame: Record<string, unknown>): ScreenCapabilities {
  const os = frame.os;
  return {
    text: frame.text === true,
    wheel_x: frame.wheel_x === true,
    vault_fill: frame.vault_fill === true,
    os: os === "linux" || os === "macos" || os === "windows" ? os : null,
  };
}

// What the panel needs from a remote frame buffer client. The panel's tests
// stand in a fake, so the states it shows are checked without a browser.
export interface ScreenViewer {
  viewOnly: boolean;
  addEventListener(
    name: "connect" | "disconnect" | "securityfailure",
    listener: (event: Event) => void,
  ): void;
  disconnect(): void;
}

// What one screen's text frames say: the viewer claims or gives back the
// screen's keyboard and mouse, or sends one input event the Computer injects.
export type ScreenFrame =
  | { type: "control"; action: "claim" | "release" }
  | { type: "input"; event: ControlEvent }
  // The viewer asks the Space to fill one Vault entry's field into the focused
  // text input. The value never travels through the browser; the entry name
  // and field key are passed through as the User chose them.
  | { type: "vault_fill"; entry: string; field: string };

// One connection to a screen: the picture and the control protocol share it.
// The transport keeps the text frames to itself, so the frame buffer client
// only ever sees the picture it asked for.
export interface ScreenTransport {
  // The raw channel the frame buffer client attaches to.
  readonly channel: unknown;
  // Sends one text frame once the connection is open.
  send(frame: ScreenFrame): void;
  // Ends the connection.
  close(): void;
}

export type ScreenTransportFactory = (
  url: string,
  onText: (text: string) => void,
) => ScreenTransport;

export type ScreenViewerFactory = (target: HTMLElement, channel: unknown) => ScreenViewer;

// What opening a screen reports besides its picture.
export interface ScreenCallbacks {
  // The picture's connection state.
  onState: (state: ScreenState, detail: string | null) => void;
  // The Space's answer to a claim or release: who holds the screen now. The
  // Space states it, so a reload or a reconnect learns the control it kept.
  onControl: (controlled: boolean) => void;
  // The Space refused the screen, or ended it with a reason.
  onError: (message: string, code?: string) => void;
  // The stage the Space reports before the picture arrives. A client that does
  // not know a phase ignores it, and an older Space sends none at all.
  onPhase?: (phase: ScreenPhase) => void;
  // What the Space and Computer can do with input. An older Space sends no
  // capabilities frame, so the callback keeps the panel's defaults.
  onCapabilities?: (capabilities: ScreenCapabilities) => void;
}

// The clients a test stands in; the browser uses the real ones.
export interface ScreenFactories {
  create?: ScreenViewerFactory;
  connect?: ScreenTransportFactory;
}

// A Local Computer's viewer is picture-only. Keeping the flag on the connection
// makes every control and input call a no-op, even if a future caller asks.
export interface ScreenOptions extends ScreenFactories {
  readOnly?: boolean;
}

// One screen, as the panel opens, controls, and closes it.
export interface Screen {
  claim(): void;
  release(): void;
  send(event: ControlEvent): void;
  vaultFill(entry: string, field: string): void;
  close(): void;
}

// Returns the WebSocket address of one Bot's screen.
//
// The picture travels on its own connection: the Chat's command surface never
// carries it.
export function screenUrl(bot: string, origin = location): string {
  const scheme = origin.protocol === "https:" ? "wss" : "ws";
  return `${scheme}://${origin.host}/api/screens/${bot}`;
}

// The raw channel noVNC's own buffering layer attaches to. noVNC installs its
// handlers on these properties and sends the handshake through `send`, so the
// object forwards both to the socket and keeps `readyState` live.
interface Channel {
  readonly readyState: number;
  readonly protocol: string;
  binaryType: string;
  onopen: ((event: Event) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
  onerror: ((event: Event) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  send(data: Parameters<WebSocket["send"]>[0]): void;
  close(): void;
}

// Opens the real connection and routes its text frames to the control
// protocol; everything binary is the picture, which noVNC reads.
function connectScreen(url: string, onText: (text: string) => void): ScreenTransport {
  const socket = new WebSocket(url);
  socket.binaryType = "arraybuffer";
  const channel: Channel = {
    get readyState() {
      return socket.readyState;
    },
    get protocol() {
      return socket.protocol;
    },
    binaryType: "arraybuffer",
    onopen: null,
    onclose: null,
    onerror: null,
    onmessage: null,
    send: (data) => socket.send(data),
    close: () => socket.close(),
  };
  socket.addEventListener("open", (event) => channel.onopen?.(event));
  socket.addEventListener("close", (event) => channel.onclose?.(event));
  socket.addEventListener("error", (event) => channel.onerror?.(event));
  socket.addEventListener("message", (event) => {
    if (typeof event.data === "string") {
      onText(event.data);
      return;
    }
    channel.onmessage?.(event);
  });
  return {
    channel,
    send: (frame) => {
      if (socket.readyState !== WebSocket.OPEN) return;
      socket.send(JSON.stringify(frame));
    },
    close: () => socket.close(),
  };
}

const defaultViewer: ScreenViewerFactory = (target, channel) =>
  // The frame buffer speaks plain binary WebSocket messages, so no subprotocol
  // is requested or negotiated; the channel is already open or opening.
  new RFB(target, channel as object, { shared: true }) as unknown as ScreenViewer;

// One text frame from the Space, when it belongs to the control protocol.
function spaceReply(
  text: string,
):
  | { controlled: boolean }
  | { error: string; code?: string }
  | { phase: ScreenPhase }
  | { capabilities: ScreenCapabilities }
  | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) return null;
  const frame = value as Record<string, unknown>;
  if (frame.type === "phase") {
    // A phase this client does not know yet is ignored like any other unknown
    // frame: it neither names a control nor reports an error.
    const phase = screenPhase(frame.phase);
    return phase === null ? null : { phase };
  }
  if (frame.type === "control" && typeof frame.controlled === "boolean") {
    return { controlled: frame.controlled };
  }
  if (frame.type === "capabilities") {
    return { capabilities: screenCapabilities(frame) };
  }
  if (typeof frame.error === "string") {
    // The Space names a stable reason for the errors a client words itself;
    // an older Space sends the message alone.
    return typeof frame.code === "string"
      ? { error: frame.error, code: frame.code }
      : { error: frame.error };
  }
  return null;
}

// Opens one Bot's screen in a container and reports what it is doing.
//
// A screen the Space cannot serve closes before its handshake finishes, so the
// panel offers a retry rather than a blank picture. The panel holds the screen
// only through the returned calls: claiming names the User, releasing gives
// the screen back, and the Space states who holds it after either one.
export function openScreen(
  target: HTMLElement,
  bot: string,
  callbacks: ScreenCallbacks,
  options: ScreenOptions = {},
): Screen {
  const create = options.create ?? defaultViewer;
  const connect = options.connect ?? connectScreen;
  const readOnly = options.readOnly === true;
  let viewer: ScreenViewer | null = null;
  let transport: ScreenTransport | null = null;
  let closed = false;
  const report = (state: ScreenState, detail: string | null = null) => {
    if (!closed) callbacks.onState(state, detail);
  };
  report("starting");
  try {
    transport = connect(screenUrl(bot), (text) => {
      if (closed) return;
      const reply = spaceReply(text);
      if (!reply) return;
      if ("error" in reply) callbacks.onError(reply.error, reply.code);
      else if ("phase" in reply) callbacks.onPhase?.(reply.phase);
      else if ("capabilities" in reply) callbacks.onCapabilities?.(reply.capabilities);
      else callbacks.onControl(reply.controlled);
    });
    viewer = create(target, transport.channel);
    // The picture is the Space's to send; this panel sends input only through
    // its own adapter while the Space says the User holds the screen.
    viewer.viewOnly = true;
  } catch (error) {
    transport?.close();
    report("failed", error instanceof Error ? error.message : String(error));
    closed = true;
    return {
      claim: () => {},
      release: () => {},
      send: () => {},
      vaultFill: () => {},
      close: () => {},
    };
  }
  viewer.addEventListener("connect", () => report("live"));
  viewer.addEventListener("disconnect", (event) => {
    const clean = (event as CustomEvent<{ clean?: boolean }>).detail?.clean ?? false;
    report(clean ? "closed" : "failed", clean ? null : "disconnected");
  });
  viewer.addEventListener("securityfailure", () => report("failed", "refused"));
  return {
    claim: () => {
      if (!closed && !readOnly) transport?.send({ type: "control", action: "claim" });
    },
    release: () => {
      if (!closed && !readOnly) transport?.send({ type: "control", action: "release" });
    },
    send: (event) => {
      if (!closed && !readOnly) transport?.send({ type: "input", event });
    },
    vaultFill: (entry, field) => {
      // A read-only Local viewer never holds control, so it cannot ask the
      // Space to fill a password either. The entry name goes out verbatim.
      if (!closed && !readOnly) transport?.send({ type: "vault_fill", entry, field });
    },
    close: () => {
      if (closed) return;
      closed = true;
      viewer?.disconnect();
      transport?.close();
    },
  };
}
