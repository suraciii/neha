import RFB from "@novnc/novnc";
import { describe, expect, it, vi } from "vitest";

import {
  connectScreen,
  openScreen,
  SCREEN_WS_OPEN_TIMEOUT_MS,
  type ScreenCapabilities,
  type ScreenFrame,
  type ScreenOptions,
  type ScreenPhase,
  type ScreenState,
  type ScreenTransport,
  type ScreenViewer,
  screenUrl,
} from "./screen";

// A viewer that records what the panel asked of it, so the panel's states are
// checked without a browser or a Space.
class FakeViewer implements ScreenViewer {
  viewOnly = false;
  focusOnClick = true;
  disconnected = false;
  qualityLevel = 6;
  compressionLevel = 2;
  private listeners = new Map<string, ((event: Event) => void)[]>();

  addEventListener(name: string, listener: (event: Event) => void) {
    const listeners = this.listeners.get(name) ?? [];
    listeners.push(listener);
    this.listeners.set(name, listeners);
  }

  disconnect() {
    this.disconnected = true;
  }

  emit(name: string, detail?: unknown) {
    for (const listener of this.listeners.get(name) ?? []) {
      listener({ detail } as unknown as Event);
    }
  }
}

// One screen connection: the picture's bytes and the control protocol's text
// frames share it, as they do against the real Space.
class FakeTransport implements ScreenTransport {
  readonly channel = {};
  readonly sent: string[] = [];
  closed = false;
  private readonly onText: (text: string) => void;

  constructor(onText: (text: string) => void) {
    this.onText = onText;
  }

  send(frame: ScreenFrame) {
    this.sent.push(JSON.stringify(frame));
  }

  close() {
    this.closed = true;
  }

  receive(text: string) {
    this.onText(text);
  }
}

function open(options: ScreenOptions = {}) {
  const states: ScreenState[] = [];
  const details: (string | null)[] = [];
  const controls: boolean[] = [];
  const errors: string[] = [];
  const phases: ScreenPhase[] = [];
  const capabilities: ScreenCapabilities[] = [];
  const ready: number[] = [];
  let viewer: FakeViewer | null = null;
  let transport: FakeTransport | null = null;
  const viewers: FakeViewer[] = [];
  const transports: FakeTransport[] = [];
  const screen = openScreen(
    document.createElement("div"),
    "bot-1",
    {
      onState: (state, detail) => {
        states.push(state);
        details.push(detail);
      },
      onControl: (controlled) => controls.push(controlled),
      onError: (message) => errors.push(message),
      onPhase: (phase) => phases.push(phase),
      onCapabilities: (next) => capabilities.push(next),
      onViewerReady: () => ready.push(1),
    },
    {
      ...options,
      create: (_target, channel) => {
        viewer = new FakeViewer();
        viewers.push(viewer);
        // The viewer gets the raw channel of the one transport.
        expect(channel).toBe(transport?.channel);
        return viewer;
      },
      connect: (_url, onText) => {
        transport = new FakeTransport(onText);
        transports.push(transport);
        return transport;
      },
    },
  );
  return {
    states,
    details,
    controls,
    errors,
    phases,
    capabilities,
    ready,
    screen,
    viewers,
    transports,
    viewer: () => viewer!,
    transport: () => transport!,
  };
}

describe("one Bot's screen", () => {
  it("starts, goes live, and closes without a retry", () => {
    const { states, details, viewer, ready } = open();
    expect(states).toEqual(["starting"]);
    // The wrapper is what makes the picture watch-only: the panel sends input
    // through its own adapter, never through the frame buffer's input path.
    expect(viewer().viewOnly).toBe(true);
    // noVNC must not take focus on a picture click; the hidden text field
    // keeps the keyboard for the whole takeover.
    expect(viewer().focusOnClick).toBe(false);

    expect(ready).toEqual([]);
    viewer().emit("connect");
    expect(states.at(-1)).toBe("live");
    expect(ready).toEqual([1]);

    viewer().emit("disconnect", { clean: true });
    expect(states.at(-1)).toBe("closed");
    expect(details.at(-1)).toBeNull();
  });

  it("reports a screen that ends without saying it is done", () => {
    const { states, details, viewer } = open();
    viewer().emit("disconnect", { clean: false });
    expect(states.at(-1)).toBe("failed");
    expect(details.at(-1)).toBe("disconnected");
  });

  it("reports a refused sign-in as a failure", () => {
    const { states, details, viewer } = open();
    viewer().emit("securityfailure");
    expect(states.at(-1)).toBe("failed");
    expect(details.at(-1)).toBe("refused");
  });

  it("claims, sends input, and releases on the picture's own connection", () => {
    const { screen, transport } = open();
    screen.claim();
    screen.send({ kind: "pointer", x: 100, y: 50 });
    screen.send({ kind: "key", keysym: 0xffe1, pressed: true });
    screen.release();
    expect(transport().sent).toEqual([
      '{"type":"control","action":"claim"}',
      '{"type":"input","event":{"kind":"pointer","x":100,"y":50}}',
      '{"type":"input","event":{"kind":"key","keysym":65505,"pressed":true}}',
      '{"type":"control","action":"release"}',
    ]);
  });

  it("never sends control or input through a read-only Local viewer", () => {
    const { screen, transport, viewer } = open({ readOnly: true });
    expect(viewer().viewOnly).toBe(true);
    screen.claim();
    screen.send({ kind: "pointer", x: 100, y: 50 });
    screen.vaultFill("corp login", "password");
    screen.release();
    expect(transport().sent).toEqual([]);
  });

  it("asks the Space to fill a Vault field with the entry name verbatim", () => {
    const { screen, transport } = open();
    screen.vaultFill("corp login", "password");
    expect(transport().sent).toEqual([
      '{"type":"vault_fill","entry":"corp login","field":"password"}',
    ]);
    // A closed screen sends nothing, and a read-only one is covered above.
    screen.close();
    screen.vaultFill("corp login", "username");
    expect(transport().sent).toHaveLength(1);
  });

  it("takes the Space's word for who holds the screen", () => {
    const { controls, errors, transport } = open();
    // A reconnected viewer inherits its account's control, and the Space says
    // so before the picture arrives.
    transport().receive('{"type":"control","controlled":true}');
    transport().receive('{"type":"control","controlled":false}');
    transport().receive('{"error":"another viewer is using this screen"}');
    // A text frame outside the control protocol is not the panel's.
    transport().receive("not json");
    transport().receive('{"type":"heartbeat"}');
    // A viewer-side frame is never the Space's answer either.
    transport().receive('{"type":"vault_fill","entry":"corp login","field":"password"}');
    expect(controls).toEqual([true, false]);
    expect(errors).toEqual(["another viewer is using this screen"]);
  });

  it("reports the startup phases it knows and ignores the rest", () => {
    const { phases, controls, errors, transport } = open();
    // The Space names the wait before the picture: waking the Computer,
    // queueing for a slot, starting its desktop, and pulling the runtime image
    // the desktop needs.
    transport().receive('{"type":"phase","phase":"waking"}');
    transport().receive('{"type":"phase","phase":"queued"}');
    transport().receive('{"type":"phase","phase":"starting_desktop"}');
    transport().receive('{"type":"phase","phase":"pulling_image"}');
    // A phase this client does not know yet, a frame with no phase, and a
    // phase that is not a string are not the panel's business.
    transport().receive('{"type":"phase","phase":"compacting"}');
    transport().receive('{"type":"phase"}');
    transport().receive('{"type":"phase","phase":7}');
    expect(phases).toEqual(["waking", "queued", "starting_desktop", "pulling_image"]);
    // A phase is not a control answer and not an error.
    expect(controls).toEqual([]);
    expect(errors).toEqual([]);
  });

  it("keeps reporting a screen for a Space that sends no phase", () => {
    const { phases, states, viewer, transport } = open();
    transport().receive('{"type":"control","controlled":false}');
    viewer().emit("connect");
    expect(states.at(-1)).toBe("live");
    expect(phases).toEqual([]);
  });

  it("reports the Space's input capabilities and keeps defaults for an old Space", () => {
    const { capabilities, controls, errors, phases, transport } = open();
    transport().receive(
      '{"type":"capabilities","text":true,"wheel_x":true,"vault_fill":false,"os":"linux"}',
    );
    // Unknown values and missing fields fall back to the conservative
    // defaults; a capability frame is not a control answer or an error.
    transport().receive('{"type":"capabilities","text":"yes","os":"plan9","extra":1}');
    expect(capabilities).toEqual([
      { text: true, wheel_x: true, vault_fill: false, os: "linux" },
      { text: false, wheel_x: false, vault_fill: false, os: null },
    ]);
    expect(controls).toEqual([]);
    expect(errors).toEqual([]);
    expect(phases).toEqual([]);

    // A Space that predates the frame sends none, and the panel keeps its
    // defaults while control still works.
    const old = open();
    old.transport().receive('{"type":"control","controlled":false}');
    expect(old.capabilities).toEqual([]);
    expect(old.controls).toEqual([false]);
  });

  it("keeps the Space's stable error code beside its message", () => {
    const heard: (readonly [string, string | undefined])[] = [];
    let transport: FakeTransport | null = null;
    openScreen(
      document.createElement("div"),
      "bot-1",
      {
        onState: () => {},
        onControl: () => {},
        onError: (message, code) => heard.push([message, code]),
      },
      {
        create: () => new FakeViewer(),
        connect: (_url, onText) => (transport = new FakeTransport(onText)),
      },
    );
    transport!.receive('{"error":"this Computer has no screen","code":"no_screen"}');
    // A Space that predates the code sends the message alone.
    transport!.receive('{"error":"the Bot moved"}');
    expect(heard).toEqual([
      ["this Computer has no screen", "no_screen"],
      ["the Bot moved", undefined],
    ]);
  });

  it("applies noVNC's picture settings and steps them down with a flow frame", () => {
    const { viewer, transport, states, controls, errors, capabilities } = open();
    // The picture starts from noVNC's own defaults.
    expect(viewer().qualityLevel).toBe(6);
    expect(viewer().compressionLevel).toBe(2);

    // A lower quality step drops JPEG quality and raises compression.
    transport().receive('{"type":"flow","action":"lower_quality","quality":4}');
    expect(viewer().qualityLevel).toBe(4);
    expect(viewer().compressionLevel).toBe(3);
    transport().receive('{"type":"flow","action":"lower_quality","quality":2}');
    expect(viewer().qualityLevel).toBe(2);
    expect(viewer().compressionLevel).toBe(4);

    // Flow frames are neither control answers, errors, capabilities, nor
    // state transitions.
    expect(states).toEqual(["starting"]);
    expect(controls).toEqual([]);
    expect(errors).toEqual([]);
    expect(capabilities).toEqual([]);

    // A quality that is not lower, an invalid quality, and unknown actions
    // leave the picture and the watch alone.
    transport().receive('{"type":"flow","action":"lower_quality","quality":6}');
    transport().receive('{"type":"flow","action":"lower_quality","quality":12}');
    transport().receive('{"type":"flow","action":"lower_quality"}');
    transport().receive('{"type":"flow","action":"raise_quality","quality":9}');
    transport().receive('{"type":"flow"}');
    expect(viewer().qualityLevel).toBe(2);
    expect(viewer().compressionLevel).toBe(4);
    expect(viewer().disconnected).toBe(false);
    expect(states).toEqual(["starting"]);
  });

  it("reconnects internally on a flow reconnect with a bounded quality step", () => {
    vi.useFakeTimers();
    try {
      const { screen, viewer, transport, viewers, transports, states, details, errors, ready } =
        open();
      viewer().emit("connect");
      expect(states).toEqual(["starting", "live"]);

      // The Space reports hard lag. The replacement must not open while the
      // old watch is still open, because the Space starts the account's
      // control grace only as it tears that watch down.
      transport().receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      expect(viewer().disconnected).toBe(false);
      expect(transport().closed).toBe(false);
      vi.advanceTimersByTime(1000);
      expect(viewers).toHaveLength(1);
      expect(states).toEqual(["starting", "live"]);
      expect(errors).toEqual([]);

      // The Space's teardown closes the old watch. The old connection is
      // dropped without a user-facing error, and the replacement opens after
      // the first backoff at the next quality step.
      viewer().emit("disconnect", { clean: true });
      expect(transport().closed).toBe(true);
      vi.advanceTimersByTime(249);
      expect(viewers).toHaveLength(1);
      vi.advanceTimersByTime(1);
      expect(viewers).toHaveLength(2);
      expect(transports).toHaveLength(2);
      expect(viewer().viewOnly).toBe(true);
      expect(viewer().focusOnClick).toBe(false);
      expect(viewer().qualityLevel).toBe(4);
      expect(viewer().compressionLevel).toBe(3);
      // The replacement viewer announces itself only when it connects.
      expect(ready).toEqual([1]);
      // A late event from the replaced viewer is ignored.
      viewers[0]?.emit("disconnect", { clean: false });
      viewers[0]?.emit("connect");
      expect(states).toEqual(["starting", "live"]);
      expect(ready).toEqual([1]);
      // The replacement viewer announces itself so the panel can reattach to
      // the new canvas.
      viewer().emit("connect");
      expect(states.at(-1)).toBe("live");
      expect(ready).toEqual([1, 1]);
      // Control and input now travel on the replacement connection.
      screen.claim();
      screen.send({ kind: "pointer", x: 1, y: 2 });
      expect(transports[1]?.sent).toEqual([
        '{"type":"control","action":"claim"}',
        '{"type":"input","event":{"kind":"pointer","x":1,"y":2}}',
      ]);
      expect(transports[0]?.sent).toEqual([]);

      // A second lag frame waits the second backoff and steps down again.
      transport().receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      vi.advanceTimersByTime(1000);
      expect(viewers).toHaveLength(2);
      viewer().emit("disconnect", { clean: false });
      vi.advanceTimersByTime(999);
      expect(viewers).toHaveLength(2);
      vi.advanceTimersByTime(1);
      expect(viewers).toHaveLength(3);
      expect(viewer().qualityLevel).toBe(2);
      expect(viewer().compressionLevel).toBe(4);
      viewer().emit("connect");
      expect(states.at(-1)).toBe("live");
      expect(ready).toEqual([1, 1, 1]);
      expect(errors).toEqual([]);
      expect(details).toEqual(states.map(() => null));

      // The budget is spent: a third lag frame opens no fourth connection,
      // and the Space's close takes the ordinary failed-disconnect path.
      transport().receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      vi.advanceTimersByTime(5000);
      expect(viewers).toHaveLength(3);
      expect(states.at(-1)).toBe("live");
      viewer().emit("disconnect", { clean: false });
      expect(states.at(-1)).toBe("failed");
      expect(details.at(-1)).toBe("disconnected");
      expect(errors).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("waits for a delayed teardown before replacing so control is kept", () => {
    vi.useFakeTimers();
    try {
      const { viewer, transport, viewers, states, controls, errors } = open();
      viewer().emit("connect");
      // The old session holds the account's control.
      transport().receive('{"type":"control","controlled":true}');
      expect(controls).toEqual([true]);

      // The Space reports hard lag and takes its time tearing the old watch
      // down: no replacement opens and no false state or error appears while
      // the old session still holds control.
      transport().receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      vi.advanceTimersByTime(1500);
      expect(viewers).toHaveLength(1);
      expect(states).toEqual(["starting", "live"]);
      expect(controls).toEqual([true]);
      expect(errors).toEqual([]);

      // The teardown finishes and the Space closes the old socket. The
      // replacement opens and inherits the account's control.
      viewer().emit("disconnect", { clean: true });
      vi.advanceTimersByTime(250);
      expect(viewers).toHaveLength(2);
      viewer().emit("connect");
      transport().receive('{"type":"control","controlled":true}');
      expect(controls).toEqual([true, true]);
      expect(states).toEqual(["starting", "live", "live"]);
      expect(errors).toEqual([]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops and resets control when the old watch does not close in time", () => {
    vi.useFakeTimers();
    try {
      const { viewer, transport, viewers, transports, states, details, controls, errors } = open();
      viewer().emit("connect");
      transport().receive('{"type":"control","controlled":true}');
      expect(controls).toEqual([true]);
      transport().receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      vi.advanceTimersByTime(1999);
      expect(viewers).toHaveLength(1);
      expect(controls).toEqual([true]);
      expect(states).toEqual(["starting", "live"]);
      // The close wait expires with teardown still uncertain: the old
      // connection is forced closed, the local control is cleared, and the
      // screen stops in a retryable failure instead of reconnecting.
      vi.advanceTimersByTime(1);
      expect(viewer().disconnected).toBe(true);
      expect(transport().closed).toBe(true);
      expect(viewers).toHaveLength(1);
      expect(transports).toHaveLength(1);
      expect(controls).toEqual([true, false]);
      expect(states).toEqual(["starting", "live", "failed"]);
      expect(details.at(-1)).toBe("disconnected");
      expect(errors).toEqual([]);
      // The old socket closing later is ignored: no false "closed" state and
      // no automatic replacement.
      viewer().emit("disconnect", { clean: true });
      vi.advanceTimersByTime(10000);
      expect(states).toEqual(["starting", "live", "failed"]);
      expect(controls).toEqual([true, false]);
      expect(viewers).toHaveLength(1);
      expect(transports).toHaveLength(1);
      expect(errors).toEqual([]);

      // The panel's retry opens a fresh screen, which works once the Space
      // has finished tearing the old watch down.
      const retryStates: ScreenState[] = [];
      const retryViewers: FakeViewer[] = [];
      const retryTransports: FakeTransport[] = [];
      const retried = openScreen(
        document.createElement("div"),
        "bot-1",
        {
          onState: (state) => retryStates.push(state),
          onControl: () => {},
          onError: (message) => errors.push(message),
        },
        {
          create: () => {
            const nextViewer = new FakeViewer();
            retryViewers.push(nextViewer);
            return nextViewer;
          },
          connect: (_url, onText) => {
            const nextTransport = new FakeTransport(onText);
            retryTransports.push(nextTransport);
            return nextTransport;
          },
        },
      );
      retryViewers[0]?.emit("connect");
      expect(retryStates).toEqual(["starting", "live"]);
      retried.claim();
      expect(retryTransports[0]?.sent).toEqual(['{"type":"control","action":"claim"}']);
      retried.close();
    } finally {
      vi.useRealTimers();
    }
  });

  it("retries a failed internal reconnect inside the same budget", () => {
    vi.useFakeTimers();
    try {
      const states: ScreenState[] = [];
      const details: (string | null)[] = [];
      const errors: string[] = [];
      const transports: FakeTransport[] = [];
      const viewers: FakeViewer[] = [];
      let created = 0;
      const screen = openScreen(
        document.createElement("div"),
        "bot-1",
        {
          onState: (state, detail) => {
            states.push(state);
            details.push(detail);
          },
          onControl: () => {},
          onError: (message) => errors.push(message),
        },
        {
          create: () => {
            created += 1;
            if (created > 1) throw new Error("no replacement picture");
            const viewer = new FakeViewer();
            viewers.push(viewer);
            return viewer;
          },
          connect: (_url, onText) => {
            const transport = new FakeTransport(onText);
            transports.push(transport);
            return transport;
          },
        },
      );
      expect(transports).toHaveLength(1);
      transports[0]?.receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      // The Space's teardown closes the old watch, starting the replacement
      // after the backoff.
      viewers[0]?.emit("disconnect", { clean: false });
      expect(transports[0]?.closed).toBe(true);
      expect(states).toEqual(["starting"]);
      expect(errors).toEqual([]);

      // The first replacement cannot be built; the second is tried after the
      // next backoff, and only its failure is reported.
      vi.advanceTimersByTime(250);
      expect(created).toBe(2);
      expect(transports).toHaveLength(2);
      expect(transports[1]?.closed).toBe(true);
      expect(states).toEqual(["starting"]);
      expect(errors).toEqual([]);
      vi.advanceTimersByTime(1000);
      expect(created).toBe(3);
      expect(transports).toHaveLength(3);
      expect(transports[2]?.closed).toBe(true);
      expect(states).toEqual(["starting", "failed"]);
      expect(details.at(-1)).toBe("no replacement picture");
      expect(errors).toEqual([]);
      screen.close();
      vi.advanceTimersByTime(5000);
      expect(transports).toHaveLength(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("cancels a pending internal reconnect when the panel closes", () => {
    vi.useFakeTimers();
    try {
      const { screen, viewer, transport, viewers } = open();
      transport().receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      screen.close();
      expect(viewer().disconnected).toBe(true);
      expect(transport().closed).toBe(true);
      vi.advanceTimersByTime(5000);
      expect(viewers).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("announces each connected viewer before the live state and never after close", () => {
    vi.useFakeTimers();
    try {
      const events: string[] = [];
      const viewers: FakeViewer[] = [];
      const transports: FakeTransport[] = [];
      const screen = openScreen(
        document.createElement("div"),
        "bot-1",
        {
          onState: (state) => events.push(`state:${state}`),
          onControl: () => {},
          onError: () => {},
          onViewerReady: () => events.push("ready"),
        },
        {
          create: () => {
            const next = new FakeViewer();
            viewers.push(next);
            return next;
          },
          connect: (_url, onText) => {
            const next = new FakeTransport(onText);
            transports.push(next);
            return next;
          },
        },
      );
      const currentViewer = viewers[0];
      const currentTransport = transports[0];
      if (!currentViewer || !currentTransport) throw new Error("the screen did not open");
      currentViewer.emit("connect");
      expect(events).toEqual(["state:starting", "ready", "state:live"]);

      // A closed screen never announces a replacement, even if the old
      // viewer or transport reports a late event.
      screen.close();
      currentViewer.emit("connect");
      currentTransport.receive('{"type":"flow","action":"reconnect","code":"lagging"}');
      currentViewer.emit("disconnect", { clean: true });
      vi.advanceTimersByTime(5000);
      expect(viewers).toHaveLength(1);
      expect(events).toEqual(["state:starting", "ready", "state:live"]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("closing the panel disconnects and reports nothing more", () => {
    const { states, screen, viewer, transport } = open();
    screen.close();
    expect(viewer().disconnected).toBe(true);
    expect(transport().closed).toBe(true);
    // Nothing the panel asked for leaves a closed screen.
    screen.claim();
    expect(transport().sent).toEqual([]);
    viewer().emit("connect");
    expect(states).toEqual(["starting"]);
  });

  it("says so when the viewer cannot be created at all", () => {
    const states: ScreenState[] = [];
    const details: (string | null)[] = [];
    const errors: string[] = [];
    openScreen(
      document.createElement("div"),
      "bot-1",
      {
        onState: (state, detail) => {
          states.push(state);
          details.push(detail);
        },
        onControl: () => {},
        onError: (message) => errors.push(message),
      },
      {
        create: () => {
          throw new Error("no frame buffer client");
        },
        connect: () => new FakeTransport(() => {}),
      },
    );
    expect(states).toEqual(["starting", "failed"]);
    expect(details.at(-1)).toBe("no frame buffer client");
    expect(errors).toEqual([]);
  });

  it("addresses the screen of one Bot on the Space's own origin", () => {
    expect(screenUrl("bot-9", { protocol: "http:", host: "neha.local:8080" } as Location)).toBe(
      "ws://neha.local:8080/api/screens/bot-9",
    );
    expect(screenUrl("bot-9", { protocol: "https:", host: "neha.example" } as Location)).toBe(
      "wss://neha.example/api/screens/bot-9",
    );
  });

  it("reports the address it was asked to open", () => {
    const urls: string[] = [];
    openScreen(
      document.createElement("div"),
      "bot-7",
      { onState: () => {}, onControl: () => {}, onError: () => {} },
      {
        create: () => new FakeViewer(),
        connect: (url, onText) => {
          urls.push(url);
          return new FakeTransport(onText);
        },
      },
    );
    expect(urls).toEqual(["ws://localhost:3000/api/screens/bot-7"]);
  });
});

// A raw WebSocket-shaped channel for noVNC's Websock.attach. It stays
// connecting, so the real RFB never performs a handshake or opens a socket.
function rawChannel() {
  return {
    readyState: 0,
    protocol: "",
    binaryType: "arraybuffer",
    onopen: null as ((event: Event) => void) | null,
    onclose: null as ((event: CloseEvent) => void) | null,
    onerror: null as ((event: Event) => void) | null,
    onmessage: null as ((event: MessageEvent) => void) | null,
    send: () => {},
    close: () => {},
  };
}

class RealViewerTransport implements ScreenTransport {
  readonly channel = rawChannel();
  readonly sent: string[] = [];
  closed = false;

  send(frame: ScreenFrame) {
    this.sent.push(JSON.stringify(frame));
  }

  close() {
    this.closed = true;
  }
}

// The real RFB needs a ResizeObserver and a 2D canvas context that jsdom does
// not provide. Neither is exercised by the focus wiring under test.
function withNoVncDom(run: () => void) {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  const getContext = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const secure = Object.getOwnPropertyDescriptor(window, "isSecureContext");
  Object.defineProperty(window, "isSecureContext", { configurable: true, value: true });
  try {
    run();
  } finally {
    getContext.mockRestore();
    vi.unstubAllGlobals();
    if (secure) Object.defineProperty(window, "isSecureContext", secure);
    else Reflect.deleteProperty(window, "isSecureContext");
  }
}

describe("the real noVNC viewer", () => {
  it("turns off focusOnClick on the actual RFB instance openScreen creates", () => {
    withNoVncDom(() => {
      const target = document.createElement("div");
      document.body.appendChild(target);
      const opened: ScreenViewer[] = [];
      openScreen(
        target,
        "bot-1",
        { onState: () => {}, onControl: () => {}, onError: () => {} },
        {
          create: (viewerTarget, channel) => {
            const viewer = new RFB(viewerTarget, channel as object, { shared: true });
            const screenViewer = viewer as unknown as ScreenViewer;
            opened.push(screenViewer);
            return screenViewer;
          },
          connect: () => new RealViewerTransport(),
        },
      );
      try {
        const viewer = opened[0];
        if (!viewer) throw new Error("openScreen did not create a viewer");
        expect(viewer.focusOnClick).toBe(false);
        expect(viewer.viewOnly).toBe(true);
        // The panel's first flow step is still applied to the real viewer.
        expect(viewer.qualityLevel).toBe(6);
        expect(viewer.compressionLevel).toBe(2);
        const canvas = target.querySelector("canvas");
        expect(canvas).not.toBeNull();
        if (!canvas) return;

        // A real mousedown on the real noVNC canvas must not steal focus.
        const textarea = document.createElement("textarea");
        document.body.appendChild(textarea);
        textarea.focus();
        expect(document.activeElement).toBe(textarea);
        canvas.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
        expect(document.activeElement).toBe(textarea);
        textarea.remove();
      } finally {
        target.remove();
      }
    });
  });

  it("shows the default RFB focus steal that turning focusOnClick off prevents", () => {
    withNoVncDom(() => {
      const target = document.createElement("div");
      const textarea = document.createElement("textarea");
      document.body.append(target, textarea);
      try {
        const viewer = new RFB(target, rawChannel(), { shared: true });
        const canvas = target.querySelector("canvas");
        expect(canvas).not.toBeNull();
        if (!canvas) return;
        expect(viewer.focusOnClick).toBe(true);
        textarea.focus();
        canvas.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
        expect(document.activeElement).toBe(canvas);

        viewer.focusOnClick = false;
        textarea.focus();
        canvas.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
        expect(document.activeElement).toBe(textarea);
      } finally {
        target.remove();
        textarea.remove();
      }
    });
  });
});

// The raw channel connectScreen hands to noVNC's buffering layer.
interface SocketChannel {
  onopen: ((event: Event) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
  onerror: ((event: Event) => void) | null;
  onmessage: ((event: MessageEvent) => void) | null;
  close(): void;
}

// A WebSocket stand-in whose browser events a test drives by hand, so the
// client's bounded handshake wait is checked without a network or a server.
class FakeSocket {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;

  readonly url: string;
  readyState = FakeSocket.CONNECTING;
  binaryType = "blob";
  protocol = "";
  closeCalls = 0;
  private readonly listeners = new Map<string, ((event: Event) => void)[]>();

  constructor(url: string) {
    this.url = url;
  }

  addEventListener(name: string, listener: (event: Event) => void) {
    const listeners = this.listeners.get(name) ?? [];
    listeners.push(listener);
    this.listeners.set(name, listeners);
  }

  send(_data: unknown) {}

  close() {
    this.closeCalls += 1;
    if (this.readyState !== FakeSocket.CLOSED) this.readyState = FakeSocket.CLOSING;
  }

  open() {
    this.readyState = FakeSocket.OPEN;
    this.dispatch("open", new Event("open"));
  }

  arriveClose(event = new CloseEvent("close", { code: 1006, wasClean: false, reason: "" })) {
    this.readyState = FakeSocket.CLOSED;
    this.dispatch("close", event);
  }

  private dispatch(name: string, event: Event) {
    for (const listener of this.listeners.get(name) ?? []) listener(event);
  }
}

function withFakeWebSocket<T>(run: (sockets: FakeSocket[]) => T): T {
  const sockets: FakeSocket[] = [];
  class StubWebSocket extends FakeSocket {
    constructor(url: string) {
      super(url);
      sockets.push(this);
    }
  }
  vi.stubGlobal("WebSocket", StubWebSocket);
  try {
    return run(sockets);
  } finally {
    vi.unstubAllGlobals();
  }
}

function onlySocket(sockets: FakeSocket[]): FakeSocket {
  const [socket] = sockets;
  if (!socket) throw new Error("connectScreen did not open a WebSocket");
  return socket;
}

describe("the WebSocket handshake", () => {
  it("gives up on a handshake that never opens and reports one unclean close", () => {
    vi.useFakeTimers();
    try {
      withFakeWebSocket((sockets) => {
        const transport = connectScreen("ws://example.test/api/screens/bot-1", () => {});
        const channel = transport.channel as SocketChannel;
        const onclose = vi.fn();
        channel.onclose = onclose;
        const socket = onlySocket(sockets);
        expect(socket.readyState).toBe(FakeSocket.CONNECTING);

        vi.advanceTimersByTime(SCREEN_WS_OPEN_TIMEOUT_MS - 1);
        expect(socket.closeCalls).toBe(0);
        expect(onclose).not.toHaveBeenCalled();

        vi.advanceTimersByTime(1);
        expect(socket.closeCalls).toBe(1);
        expect(onclose).toHaveBeenCalledTimes(1);
        expect(onclose).toHaveBeenCalledWith(
          expect.objectContaining({ type: "close", code: 1006, wasClean: false }),
        );

        // The browser's own close event arrives later and must not report the
        // same drop a second time, and no timer remains to fire again either.
        socket.arriveClose();
        vi.advanceTimersByTime(10 * 60_000);
        expect(socket.closeCalls).toBe(1);
        expect(onclose).toHaveBeenCalledTimes(1);
        expect(vi.getTimerCount()).toBe(0);
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("leaves an open socket waiting for the picture without a client timeout", () => {
    vi.useFakeTimers();
    try {
      withFakeWebSocket((sockets) => {
        const transport = connectScreen("ws://example.test/api/screens/bot-1", () => {});
        const channel = transport.channel as SocketChannel;
        const onopen = vi.fn();
        const onclose = vi.fn();
        channel.onopen = onopen;
        channel.onclose = onclose;
        const socket = onlySocket(sockets);

        vi.advanceTimersByTime(SCREEN_WS_OPEN_TIMEOUT_MS - 1);
        socket.open();
        expect(onopen).toHaveBeenCalledTimes(1);
        expect(vi.getTimerCount()).toBe(0);

        // The Space may wait minutes before sending the picture; the client
        // keeps the open connection and reports no close.
        vi.advanceTimersByTime(10 * 60_000);
        expect(socket.closeCalls).toBe(0);
        expect(socket.readyState).toBe(FakeSocket.OPEN);
        expect(onclose).not.toHaveBeenCalled();
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("still reports the timeout when the socket refuses to close", () => {
    vi.useFakeTimers();
    try {
      withFakeWebSocket((sockets) => {
        const transport = connectScreen("ws://example.test/api/screens/bot-1", () => {});
        const channel = transport.channel as SocketChannel;
        const onclose = vi.fn();
        channel.onclose = onclose;
        const socket = onlySocket(sockets);
        socket.close = () => {
          throw new Error("the socket is already closed");
        };

        vi.advanceTimersByTime(SCREEN_WS_OPEN_TIMEOUT_MS);
        expect(onclose).toHaveBeenCalledTimes(1);
        expect(onclose).toHaveBeenCalledWith(
          expect.objectContaining({ type: "close", code: 1006, wasClean: false }),
        );
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("clears the handshake timer when the screen closes the connection", () => {
    vi.useFakeTimers();
    try {
      withFakeWebSocket((sockets) => {
        const transport = connectScreen("ws://example.test/api/screens/bot-1", () => {});
        const channel = transport.channel as SocketChannel;
        const onclose = vi.fn();
        channel.onclose = onclose;
        const socket = onlySocket(sockets);

        transport.close();
        expect(socket.closeCalls).toBe(1);
        expect(vi.getTimerCount()).toBe(0);
        vi.advanceTimersByTime(SCREEN_WS_OPEN_TIMEOUT_MS * 2);
        expect(onclose).not.toHaveBeenCalled();

        // The socket's own close event is still delivered, and exactly once.
        const close = new CloseEvent("close", { code: 1006, wasClean: false, reason: "" });
        socket.arriveClose(close);
        expect(onclose).toHaveBeenCalledTimes(1);
        expect(onclose).toHaveBeenCalledWith(close);
        vi.advanceTimersByTime(SCREEN_WS_OPEN_TIMEOUT_MS);
        expect(socket.closeCalls).toBe(1);
        expect(onclose).toHaveBeenCalledTimes(1);
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("moves a screen whose handshake stalls to a retryable failure", () => {
    vi.useFakeTimers();
    try {
      withFakeWebSocket((sockets) => {
        const states: ScreenState[] = [];
        const details: (string | null)[] = [];
        let viewer: FakeViewer | null = null;
        const screen = openScreen(
          document.createElement("div"),
          "bot-1",
          {
            onState: (state, detail) => {
              states.push(state);
              details.push(detail);
            },
            onControl: () => {},
            onError: () => {},
          },
          {
            create: (_target, channel) => {
              viewer = new FakeViewer();
              const raw = channel as SocketChannel;
              raw.onopen = () => viewer?.emit("connect");
              raw.onclose = () => viewer?.emit("disconnect", { clean: false });
              return viewer;
            },
          },
        );
        const socket = onlySocket(sockets);
        expect(states).toEqual(["starting"]);
        expect(socket.url).toBe("ws://localhost:3000/api/screens/bot-1");

        vi.advanceTimersByTime(SCREEN_WS_OPEN_TIMEOUT_MS);
        expect(socket.closeCalls).toBe(1);
        expect(states).toEqual(["starting", "failed"]);
        expect(details).toEqual([null, "disconnected"]);

        // The browser's late close event changes nothing.
        socket.arriveClose();
        expect(states).toEqual(["starting", "failed"]);
        screen.close();
      });
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps an open screen starting for as long as the Space takes", () => {
    vi.useFakeTimers();
    try {
      withFakeWebSocket((sockets) => {
        const states: ScreenState[] = [];
        const screen = openScreen(
          document.createElement("div"),
          "bot-1",
          {
            onState: (state) => {
              states.push(state);
            },
            onControl: () => {},
            onError: () => {},
          },
          {
            create: () => new FakeViewer(),
          },
        );
        const socket = onlySocket(sockets);
        socket.open();
        // The WebSocket is open but the picture has not connected yet: the
        // screen stays starting and no client timeout closes or fails it.
        vi.advanceTimersByTime(10 * 60_000);
        expect(socket.closeCalls).toBe(0);
        expect(socket.readyState).toBe(FakeSocket.OPEN);
        expect(states).toEqual(["starting"]);
        screen.close();
      });
    } finally {
      vi.useRealTimers();
    }
  });
});
