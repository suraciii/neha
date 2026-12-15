import { describe, expect, it } from "vitest";

import {
  openScreen,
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
  disconnected = false;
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
  let viewer: FakeViewer | null = null;
  let transport: FakeTransport | null = null;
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
    },
    {
      ...options,
      create: (_target, channel) => {
        viewer = new FakeViewer();
        // The viewer gets the raw channel of the one transport.
        expect(channel).toBe(transport?.channel);
        return viewer;
      },
      connect: (_url, onText) => {
        transport = new FakeTransport(onText);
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
    screen,
    viewer: () => viewer!,
    transport: () => transport!,
  };
}

describe("one Bot's screen", () => {
  it("starts, goes live, and closes without a retry", () => {
    const { states, details, viewer } = open();
    expect(states).toEqual(["starting"]);
    // The wrapper is what makes the picture watch-only: the panel sends input
    // through its own adapter, never through the frame buffer's input path.
    expect(viewer().viewOnly).toBe(true);

    viewer().emit("connect");
    expect(states.at(-1)).toBe("live");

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
    // starting its desktop, and pulling the runtime image the desktop needs.
    transport().receive('{"type":"phase","phase":"waking"}');
    transport().receive('{"type":"phase","phase":"starting_desktop"}');
    transport().receive('{"type":"phase","phase":"pulling_image"}');
    // A phase this client does not know yet, a frame with no phase, and a
    // phase that is not a string are not the panel's business.
    transport().receive('{"type":"phase","phase":"compacting"}');
    transport().receive('{"type":"phase"}');
    transport().receive('{"type":"phase","phase":7}');
    expect(phases).toEqual(["waking", "starting_desktop", "pulling_image"]);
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
