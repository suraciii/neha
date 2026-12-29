import RFB from "@novnc/novnc";
import { spaceEndpoints } from "@/generated/endpoints";

import type { ControlEvent } from "./input";

// What the panel shows about one screen.
export type ScreenState = "starting" | "live" | "failed" | "closed";

// The stage the Space reports while a screen has no picture yet: waking its
// Computer, waiting for an active Hosted Worker slot, starting that Computer's
// desktop, or pulling the runtime image the desktop first needs. An older
// Space reports none of these, so a phase is only ever an extra detail about
// the wait.
export type ScreenPhase = "waking" | "queued" | "starting_desktop" | "pulling_image";

const SCREEN_PHASES: readonly ScreenPhase[] = [
  "waking",
  "queued",
  "starting_desktop",
  "pulling_image",
];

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

// One noVNC picture setting: JPEG quality and compression level, both in
// noVNC's 0-9 range. The first step is noVNC's own default; each later step
// trades picture sharpness and encoding work for a smaller stream on a link
// that cannot keep up. The Space's flow policy asks for the same qualities
// (6, 4, 2).
export interface ScreenFlowSettings {
  quality: number;
  compression: number;
}

const SCREEN_FLOW_STEPS: readonly ScreenFlowSettings[] = [
  { quality: 6, compression: 2 },
  { quality: 4, compression: 3 },
  { quality: 2, compression: 4 },
];

// Bounded internal reconnects after the Space reports lag, and the wait before
// each one. Two attempts give a weak link a chance to recover without looping;
// the growing wait keeps a Space that is still ending the old watch from being
// hit again at once.
const SCREEN_FLOW_RECONNECT_DELAYS_MS = [250, 1000] as const;

// How long a replacement waits for the old connection to close after the
// Space's reconnect frame. The Space starts the account's control grace while
// it tears the old watch down and closes that socket after the teardown, so
// the close is the signal that a replacement can inherit the control. The wait
// is bounded: if the old socket never closes, teardown is uncertain, so the
// screen stops in a retryable failure instead of opening a replacement that
// might not inherit the account's control.
const SCREEN_FLOW_CLOSE_WAIT_MS = 2000;

// The step for one quality the Space asked for, never above the current step.
// Steps are ordered from noVNC's default down to the floor.
function flowLevelFor(quality: number, current: number): number {
  let target = SCREEN_FLOW_STEPS.length - 1;
  for (const [index, step] of SCREEN_FLOW_STEPS.entries()) {
    if (step.quality <= quality) {
      target = index;
      break;
    }
  }
  return Math.max(current, target);
}

// What the panel needs from a remote frame buffer client. The panel's tests
// stand in a fake, so the states it shows are checked without a browser.
export interface ScreenViewer {
  viewOnly: boolean;
  // noVNC takes focus on a picture click by default, even while view-only.
  // The screen turns it off so its own hidden text field keeps the keyboard.
  focusOnClick: boolean;
  // noVNC's Tight-encoding knobs (0-9). Optional so a test fake may omit them;
  // the panel sets them only when the viewer has them.
  qualityLevel?: number;
  compressionLevel?: number;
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

// What the Space asks of one screen's picture flow: step quality down, or
// reconnect at a lower setting. The frame is additive: an older client
// ignores it like any other frame it does not know.
export type ScreenFlow =
  { action: "lower_quality"; quality: number } | { action: "reconnect"; code: string | null };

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
  // A new viewer connected and placed its picture in the target. Fired once
  // for each connection, right after that viewer's `connect` event and before
  // `onState("live")`, including each internal `flow: reconnect` replacement.
  // A replaced viewer's late `connect` and a closed screen never call it, so
  // the panel can look for a replacement canvas and reattach to it.
  onViewerReady?: () => void;
  // The Space's answer to a claim or release: who holds the screen now. The
  // Space states it, so a reload or a reconnect learns the control it kept.
  // A stalled teardown tells the panel the local control is no longer known
  // (false) until a new watch states it again.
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
  return `${scheme}://${origin.host}${spaceEndpoints.screensByBot(bot)}`;
}

// How long the client waits for a WebSocket handshake to reach OPEN. Only
// CONNECTING -> OPEN is bounded: once open, the Space may legitimately take up
// to 10 minutes to pull the runtime image before it sends the picture, so an
// open connection is never timed out from here.
export const SCREEN_WS_OPEN_TIMEOUT_MS = 15_000;

// The close the frame buffer client sees when the handshake stalled. It is
// unclean so the panel offers a retry instead of treating the screen as done.
function handshakeTimeoutClose(): CloseEvent {
  return new CloseEvent("close", { code: 1006, reason: "", wasClean: false });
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
export function connectScreen(url: string, onText: (text: string) => void): ScreenTransport {
  const socket = new WebSocket(url);
  socket.binaryType = "arraybuffer";
  // Whether the close has already been reported to the frame buffer client.
  // A handshake timeout reports it itself, so the browser's later close event
  // must not report the same drop twice; once settled, no socket event is
  // forwarded to the client any more.
  let settled = false;
  // The handshake is the only part bounded here. The timer is cleared as soon
  // as the socket opens, closes, or this side closes it, so an open screen may
  // wait for the Space's picture as long as the Space allows.
  let openTimer: ReturnType<typeof setTimeout> | null = null;
  const clearOpenTimer = () => {
    if (openTimer !== null) {
      clearTimeout(openTimer);
      openTimer = null;
    }
  };
  const closeSocket = () => {
    clearOpenTimer();
    socket.close();
  };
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
    close: closeSocket,
  };
  openTimer = setTimeout(() => {
    openTimer = null;
    // The handshake may have finished while the browser queued the open or
    // close event; only a socket still in CONNECTING is stalled.
    if (settled || socket.readyState !== WebSocket.CONNECTING) return;
    settled = true;
    try {
      socket.close();
    } catch {
      // A half-dead socket may refuse to close; the synthesized close below
      // still ends the frame buffer client's wait.
    }
    channel.onclose?.(handshakeTimeoutClose());
  }, SCREEN_WS_OPEN_TIMEOUT_MS);
  socket.addEventListener("open", (event) => {
    clearOpenTimer();
    if (settled) return;
    channel.onopen?.(event);
  });
  socket.addEventListener("close", (event) => {
    clearOpenTimer();
    if (settled) return;
    settled = true;
    channel.onclose?.(event);
  });
  socket.addEventListener("error", (event) => {
    if (settled) return;
    channel.onerror?.(event);
  });
  socket.addEventListener("message", (event) => {
    if (settled) return;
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
    close: closeSocket,
  };
}

const defaultViewer: ScreenViewerFactory = (target, channel) => {
  // The frame buffer speaks plain binary WebSocket messages, so no subprotocol
  // is requested or negotiated; the channel is already open or opening.
  const viewer = new RFB(target, channel as object, { shared: true });
  // noVNC validates both properties as 0-9 and builds its encoding list from
  // them; the panel applies its current flow step right after creation.
  const [initial] = SCREEN_FLOW_STEPS;
  if (initial) {
    viewer.qualityLevel = initial.quality;
    viewer.compressionLevel = initial.compression;
  }
  return viewer as unknown as ScreenViewer;
};

// One flow frame the Space sent, when this client knows what it asks.
//
// `lower_quality` names a JPEG quality in noVNC's 0-9 range; anything else is
// ignored like an unknown frame. `reconnect` may name why, and a client that
// does not know the code still reconnects.
function screenFlow(frame: Record<string, unknown>): ScreenFlow | null {
  if (frame.action === "lower_quality") {
    const quality = frame.quality;
    if (typeof quality !== "number" || !Number.isInteger(quality) || quality < 0 || quality > 9) {
      return null;
    }
    return { action: "lower_quality", quality };
  }
  if (frame.action === "reconnect") {
    return { action: "reconnect", code: typeof frame.code === "string" ? frame.code : null };
  }
  return null;
}

// One text frame from the Space, when it belongs to the control protocol.
function spaceReply(
  text: string,
):
  | { controlled: boolean }
  | { error: string; code?: string }
  | { phase: ScreenPhase }
  | { capabilities: ScreenCapabilities }
  | { flow: ScreenFlow }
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
  if (frame.type === "flow") {
    const flow = screenFlow(frame);
    return flow === null ? null : { flow };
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
  let closed = false;
  // Bumped whenever the current connection is dropped, so events and text
  // frames from a viewer or transport being replaced are ignored.
  let generation = 0;
  let active: { viewer: ScreenViewer; transport: ScreenTransport } | null = null;
  // Which step of the picture settings the screen asks for. It only moves
  // down: a flow frame never raises a quality the Space already lowered.
  let flowLevel = 0;
  // How many internal reconnects this screen has started.
  let reconnects = 0;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  // A replacement is on its way: either waiting for the old watch to close or
  // opening. Flow frames from the connection being replaced are ignored.
  let reconnecting = false;
  // The Space's reconnect frame arrived and its teardown has not closed the
  // old socket yet.
  let awaitingClose = false;
  // Who the Space last said holds the screen's keyboard and mouse.
  let controlled = false;
  const report = (state: ScreenState, detail: string | null = null) => {
    if (!closed) callbacks.onState(state, detail);
  };

  // Applies the current flow step to a viewer that exposes noVNC's knobs.
  const applyFlowLevel = (viewer: ScreenViewer) => {
    const step = SCREEN_FLOW_STEPS[flowLevel];
    if (!step) return;
    if ("qualityLevel" in viewer) viewer.qualityLevel = step.quality;
    if ("compressionLevel" in viewer) viewer.compressionLevel = step.compression;
  };

  // Drops the active connection without reporting it: whatever replaces it
  // (a lower-quality reconnect) is the panel's own decision, not a drop the
  // User should see as an error.
  const dropConnection = (disconnectViewer: boolean) => {
    generation += 1;
    const connection = active;
    active = null;
    if (!connection) return;
    if (disconnectViewer) connection.viewer.disconnect();
    connection.transport.close();
  };

  // Clears whichever reconnect timer is waiting.
  const clearReconnectTimer = () => {
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
  };

  // Waits out the next backoff, then opens a replacement picture. Returns
  // false when the screen has no attempts left or is already closed.
  const scheduleReconnect = (): boolean => {
    if (closed) return false;
    const delay = SCREEN_FLOW_RECONNECT_DELAYS_MS[reconnects];
    if (delay === undefined) return false;
    reconnects += 1;
    reconnecting = true;
    clearReconnectTimer();
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      if (closed) return;
      try {
        openConnection(true);
      } catch (error) {
        // A replacement that could not be built is retried inside the same
        // bounded budget; only the last failure reaches the panel.
        if (!scheduleReconnect()) {
          reconnecting = false;
          awaitingClose = false;
          report("failed", error instanceof Error ? error.message : String(error));
        }
      }
    }, delay);
    return true;
  };

  // Waits for the Space to close the old watch before opening its
  // replacement. Opening while the old session still held the control would
  // start a session that cannot inherit it; the Space starts the grace before
  // closing the socket, so the close is the safe point. If the socket does not
  // close within the bounded wait, teardown is uncertain: the old connection
  // is forced closed, local control is cleared, and the screen stops in a
  // retryable failure. The panel's retry opens a fresh screen once the Space
  // has finished tearing the old watch down.
  const waitForOldClose = () => {
    awaitingClose = true;
    clearReconnectTimer();
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      if (closed || !awaitingClose) return;
      awaitingClose = false;
      dropConnection(true);
      reconnecting = false;
      if (controlled) {
        controlled = false;
        callbacks.onControl(false);
      }
      report("failed", "disconnected");
    }, SCREEN_FLOW_CLOSE_WAIT_MS);
  };

  // Opens one transport and viewer. Text frames and viewer events from an
  // older generation are ignored, so tearing down a replaced connection never
  // reports a false failure.
  const openConnection = (reconnectAttempt: boolean) => {
    const current = ++generation;
    let nextTransport: ScreenTransport | null = null;
    try {
      const transport = connect(screenUrl(bot), (text) => {
        if (closed || current !== generation) return;
        const reply = spaceReply(text);
        if (!reply) return;
        if ("error" in reply) callbacks.onError(reply.error, reply.code);
        else if ("phase" in reply) callbacks.onPhase?.(reply.phase);
        else if ("capabilities" in reply) callbacks.onCapabilities?.(reply.capabilities);
        else if ("flow" in reply) applyFlow(reply.flow);
        else {
          controlled = reply.controlled;
          callbacks.onControl(reply.controlled);
        }
      });
      nextTransport = transport;
      const viewer = create(target, transport.channel);
      // The picture is the Space's to send; this panel sends input only
      // through its own adapter while the Space says the User holds the
      // screen.
      viewer.viewOnly = true;
      // noVNC would otherwise focus its canvas on every click or touch, which
      // steals focus from the hidden text field and closes the soft keyboard.
      viewer.focusOnClick = false;
      applyFlowLevel(viewer);
      active = { viewer, transport };
      let live = false;
      viewer.addEventListener("connect", () => {
        if (closed || current !== generation) return;
        live = true;
        reconnecting = false;
        awaitingClose = false;
        callbacks.onViewerReady?.();
        report("live");
      });
      viewer.addEventListener("disconnect", (event) => {
        if (closed || current !== generation) return;
        const clean = (event as CustomEvent<{ clean?: boolean }>).detail?.clean ?? false;
        if (awaitingClose) {
          // The Space's own teardown closed the watch being replaced. Its
          // control grace is in place now, so the replacement can open and
          // inherit the account's control without a false error.
          awaitingClose = false;
          clearReconnectTimer();
          dropConnection(false);
          if (!scheduleReconnect()) {
            reconnecting = false;
            report("failed", "disconnected");
          }
          return;
        }
        if (!clean && reconnectAttempt && !live) {
          // The replacement picture never came up: retry within the same
          // budget instead of showing an error the User can only retry.
          dropConnection(false);
          if (scheduleReconnect()) return;
          reconnecting = false;
          report("failed", "disconnected");
          return;
        }
        reconnecting = false;
        awaitingClose = false;
        report(clean ? "closed" : "failed", clean ? null : "disconnected");
      });
      viewer.addEventListener("securityfailure", () => {
        if (closed || current !== generation) return;
        reconnecting = false;
        awaitingClose = false;
        report("failed", "refused");
      });
    } catch (error) {
      generation += 1;
      nextTransport?.close();
      throw error;
    }
  };

  // Applies one flow frame from the Space. A lower quality keeps the watch; a
  // reconnect steps the picture down and opens a replacement after the old
  // watch closes, inside the bounded budget, so the Space's control grace has
  // started and the replacement inherits the account's control. If the Space
  // does not close the old watch in time, the screen stops with a retryable
  // failure rather than risking a session that cannot inherit control.
  const applyFlow = (flow: ScreenFlow) => {
    if (closed || reconnecting) return;
    if (flow.action === "lower_quality") {
      const next = flowLevelFor(flow.quality, flowLevel);
      if (next === flowLevel) return;
      flowLevel = next;
      if (active) applyFlowLevel(active.viewer);
      return;
    }
    if (SCREEN_FLOW_RECONNECT_DELAYS_MS[reconnects] === undefined) {
      // No attempts left: let the Space's close reach the disconnect handler,
      // which reports the drop exactly as it does for any other screen.
      return;
    }
    flowLevel = Math.min(flowLevel + 1, SCREEN_FLOW_STEPS.length - 1);
    reconnecting = true;
    if (!active) {
      if (!scheduleReconnect()) {
        reconnecting = false;
        report("failed", "disconnected");
      }
      return;
    }
    waitForOldClose();
  };

  report("starting");
  try {
    openConnection(false);
  } catch (error) {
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
  return {
    claim: () => {
      if (!closed && !readOnly) active?.transport.send({ type: "control", action: "claim" });
    },
    release: () => {
      if (!closed && !readOnly) active?.transport.send({ type: "control", action: "release" });
    },
    send: (event) => {
      if (!closed && !readOnly) active?.transport.send({ type: "input", event });
    },
    vaultFill: (entry, field) => {
      // A read-only Local viewer never holds control, so it cannot ask the
      // Space to fill a password either. The entry name goes out verbatim.
      if (!closed && !readOnly) active?.transport.send({ type: "vault_fill", entry, field });
    },
    close: () => {
      if (closed) return;
      closed = true;
      clearReconnectTimer();
      awaitingClose = false;
      reconnecting = false;
      dropConnection(true);
    },
  };
}
