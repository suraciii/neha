// The panel's controls: watching, taking the screen, giving it back, and the
// Space's word about who holds it. The frame buffer client is stood in, so the
// panel is checked without a picture or a browser.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  Commands,
  Computer,
  FileSummary,
  RunActivity,
  ScreenIntent,
  VaultEntry,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/shortcuts";
import type { ControlEvent, InputOptions } from "../model/input";
import type { ScreenCallbacks, ScreenCapabilities, ScreenOptions } from "../model/screen";
import ScreenPanel from "./ScreenPanel";

const opened = vi.hoisted(() => ({
  screens: [] as {
    claim: ReturnType<typeof vi.fn>;
    release: ReturnType<typeof vi.fn>;
    send: ReturnType<typeof vi.fn>;
    vaultFill: ReturnType<typeof vi.fn>;
    close: ReturnType<typeof vi.fn>;
  }[],
  callbacks: [] as ScreenCallbacks[],
  options: [] as ScreenOptions[],
  inputOptions: [] as InputOptions[],
  display: { width: 1280, height: 800 },
}));

vi.mock("../model/screen", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../model/screen")>();
  return {
    ...actual,
    openScreen: (
      target: HTMLElement,
      _bot: string,
      callbacks: ScreenCallbacks,
      options: ScreenOptions,
    ) => {
      // The real frame buffer appends its canvas while it handshakes. The
      // panel reads that canvas's pixel size to fit the picture.
      const canvas = document.createElement("canvas");
      canvas.width = opened.display.width;
      canvas.height = opened.display.height;
      target.appendChild(canvas);
      const screen = {
        claim: vi.fn(),
        release: vi.fn(),
        send: vi.fn(),
        vaultFill: vi.fn(),
        close: vi.fn(),
      };
      opened.screens.push(screen);
      opened.callbacks.push(callbacks);
      opened.options.push(options);
      return screen;
    },
  };
});

// Keep the real gesture adapter, but record the options the panel hands it so
// tests can drive the model's cursor, ripple, long-press, and pan-end callbacks.
vi.mock("../model/input", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../model/input")>();
  return {
    ...actual,
    attachInput: (
      canvas: HTMLCanvasElement,
      send: (event: ControlEvent) => void,
      options: InputOptions,
    ) => {
      opened.inputOptions.push(options);
      return actual.attachInput(canvas, send, options);
    },
  };
});

function current() {
  const screen = opened.screens.at(-1);
  const callbacks = opened.callbacks.at(-1);
  if (!screen || !callbacks) throw new Error("the panel did not open a screen");
  return { screen, callbacks, options: opened.options.at(-1) ?? {} };
}

function inputOptions(): InputOptions {
  const options = opened.inputOptions.at(-1);
  if (!options) throw new Error("the panel did not attach input");
  return options;
}

// One saved login entry as vault_list answers it. The secret values are real
// strings so a test can prove the picker never renders them.
function vaultEntry(overrides: Partial<VaultEntry> = {}): VaultEntry {
  return {
    entry: "e1",
    kind: "secret",
    name: "corp-login",
    label: "Corp login",
    hint: "Corp sign-in",
    bots: "all",
    readable: true,
    last_used: null,
    owner: "u1",
    template: "login",
    schema: null,
    values: {
      url: "https://intranet.example",
      username: "ada",
      password: "hunter2-secret",
    },
    variables: [],
    ...overrides,
  };
}

function chatFile(id: string, name: string, size = 1024): FileSummary {
  return {
    id,
    chat: "h1",
    name,
    media_type: "text/plain",
    size,
    sha256: "ab".repeat(32),
    author: { kind: "user", id: "u1" },
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
  };
}

function screenActivity(
  intent: ScreenIntent,
  options: {
    computer?: string | null;
    status?: "running" | "succeeded" | "failed" | "unknown";
    action?: string;
    run?: string;
  } = {},
): RunActivity {
  return {
    run: options.run ?? "r1",
    step: 1,
    actions: [
      {
        action: options.action ?? "a1",
        step: 1,
        tool: "screen_act",
        server: null,
        computer: options.computer === undefined ? "p1" : options.computer,
        status: options.status ?? "running",
        error: null,
        image: null,
        screen: intent,
      },
    ],
    plan: [],
    files: [],
    error: null,
    usage: null,
  };
}

function processSession(overrides: Record<string, unknown> = {}) {
  return {
    session_id: "s1",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: "2026-01-01T00:00:00.000Z",
    can_inspect: true,
    can_stop: true,
    label: "Dev server",
    command: "bun dev",
    cwd: "/work",
    pty: true,
    ...overrides,
  };
}

function processCommands(sessions: ReturnType<typeof processSession>[] = []) {
  const command = vi.fn(async (name: string) => {
    if (name === "process_session_list") return { sessions };
    throw new Error(`unexpected command ${name}`);
  });
  return { commands: { command } as unknown as Commands, command };
}

function live() {
  const { callbacks } = current();
  flush(() => callbacks.onState("live", null));
}

function ariaButton(view: ReturnType<typeof render>, label: string): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
  if (!found) throw new Error(`no ${label} button in the panel`);
  return found;
}

function button(view: ReturnType<typeof render>, className: string): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(`.${className}`);
  if (!found) throw new Error(`no ${className} in the panel`);
  return found;
}

function workbenchTab(view: ReturnType<typeof render>, label: string): HTMLButtonElement {
  const tabs = [
    ...view.container.querySelectorAll<HTMLButtonElement>(
      ".screen__workbench-tabs .segmented__item",
    ),
  ];
  const found = tabs.find((tab) => tab.textContent?.trim() === label);
  if (!found) throw new Error(`no ${label} workbench tab in the panel`);
  return found;
}

function workbenchLabels(view: ReturnType<typeof render>): string[] {
  return [
    ...view.container.querySelectorAll<HTMLButtonElement>(
      ".screen__workbench-tabs .segmented__item",
    ),
  ].map((tab) => tab.textContent?.trim() ?? "");
}

function ringPosition(view: ReturnType<typeof render>): number[] {
  const spot = view.container.querySelector<HTMLElement>(".screen__intent-spot");
  return [...(spot?.style.transform ?? "").matchAll(/(-?[\d.]+)px/g)].map((match) =>
    Number(match[1]),
  );
}

function control(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(".screen__action");
  if (!found) throw new Error("no control button in the panel");
  return found;
}

function note(view: ReturnType<typeof render>): string {
  return view.container.querySelector(".screen__note")?.textContent ?? "";
}

function pointerEvent(
  element: Element,
  type: "pointerdown" | "pointermove" | "pointerup",
  pointerType: string,
  clientX = 0,
  clientY = 0,
) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  for (const [name, value] of Object.entries({
    pointerType,
    pointerId: 1,
    clientX,
    clientY,
    button: 0,
  })) {
    Object.defineProperty(event, name, { value });
  }
  element.dispatchEvent(event);
  flush();
}

function capabilities(
  os: ScreenCapabilities["os"],
  text = true,
  vaultFill = false,
): ScreenCapabilities {
  return { text, wheel_x: false, vault_fill: vaultFill, os };
}

let restoreClipboard: (() => void) | null = null;

function stubClipboard(readText: () => Promise<string>) {
  restoreClipboard?.();
  const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { readText: vi.fn(readText) },
  });
  restoreClipboard = () => {
    if (previous) Object.defineProperty(navigator, "clipboard", previous);
    else Reflect.deleteProperty(navigator, "clipboard");
  };
}

beforeEach(() => {
  opened.screens.length = 0;
  opened.callbacks.length = 0;
  opened.options.length = 0;
  opened.inputOptions.length = 0;
  opened.display = { width: 1280, height: 800 };
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  restoreClipboard?.();
  restoreClipboard = null;
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("the screen panel's controls", () => {
  it("takes the screen, shows who holds it, and gives it back", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    expect(control(view).textContent).toBe("Take control");
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Watching");

    fireEvent.click(control(view));
    expect(current().screen.claim).toHaveBeenCalledTimes(1);

    // The Space states the result; the panel does not assume its request won.
    flush(() => current().callbacks.onControl(true));
    expect(control(view).textContent).toBe("I'm done");
    expect(view.container.querySelector(".screen__control")?.textContent).toBe(
      "You have the screen",
    );
    // The permanent hint is gone; the control pill's tooltip still says the
    // Bot is paused, and the takeover notice fades on its own.
    expect(view.container.querySelector(".screen__control")?.getAttribute("title")).toContain(
      "the Bot is paused",
    );
    expect(view.container.querySelector(".screen__takeover")?.textContent).toBe(
      "You have the screen · Esc to exit",
    );

    fireEvent.click(control(view));
    flush();
    expect(current().screen.release).toHaveBeenCalledTimes(1);
    // The panel keeps the Space's confirmed control until the Space says the
    // release landed, and shows the release in progress.
    expect(control(view).textContent).toBe("Releasing…");
    expect(control(view).disabled).toBe(true);
    expect(view.container.querySelector(".screen__control")?.textContent).toBe(
      "You have the screen",
    );
    flush(() => current().callbacks.onControl(false));
    expect(control(view).textContent).toBe("Take control");
  });

  it("closes a read-only Local viewer with I'm done and offers no control", () => {
    const onClose = vi.fn();
    const view = render(() => <ScreenPanel bot="b1" onClose={onClose} readOnly />);
    live();
    expect(current().options.readOnly).toBe(true);
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Read-only");
    expect(view.container.textContent).not.toContain("Take control");
    expect(control(view).textContent).toBe("I'm done");
    fireEvent.click(control(view));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(current().screen.claim).not.toHaveBeenCalled();
    expect(current().screen.release).not.toHaveBeenCalled();
    expect(current().screen.send).not.toHaveBeenCalled();
  });

  it("reopens read-only when the Local control capability is withdrawn", () => {
    const [readOnly, setReadOnly] = createSignal(false);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} readOnly={readOnly()} />);
    live();
    flush(() => current().callbacks.onControl(true));
    const controlled = current().screen;

    setReadOnly(true);
    flush();
    expect(controlled.release).toHaveBeenCalledTimes(1);
    expect(controlled.close).toHaveBeenCalledTimes(1);
    expect(opened.screens).toHaveLength(2);
    expect(current().options.readOnly).toBe(true);
    live();
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Read-only");
    expect(view.container.textContent).not.toContain("Take control");
    expect(current().screen.claim).not.toHaveBeenCalled();
  });

  it("keeps the connection when a readOnly prop recomputes to the same value", () => {
    const [mode, setMode] = createSignal<"watch" | "control" | "read">("watch");
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} readOnly={mode() === "read"} />
    ));
    live();
    expect(opened.screens).toHaveLength(1);

    // The same readOnly answer must not reopen the screen when a related prop
    // recomputes.
    setMode("control");
    flush();
    expect(opened.screens).toHaveLength(1);
    expect(current().screen.close).not.toHaveBeenCalled();

    // A different access mode still replaces the connection.
    setMode("read");
    flush();
    expect(opened.screens).toHaveLength(2);
    expect(current().options.readOnly).toBe(true);
    view.unmount();
  });

  it("keeps the screen after a refused release and gives it back on a retry", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onControl(true));
    expect(control(view).textContent).toBe("I'm done");

    // The Space refuses the release: the panel stays in the confirming state,
    // shows the error, and offers the release again.
    fireEvent.click(control(view));
    flush();
    expect(current().screen.release).toHaveBeenCalledTimes(1);
    expect(control(view).textContent).toBe("Releasing…");
    flush(() => current().callbacks.onError("the screen could not be given back"));
    expect(control(view).textContent).toBe("I'm done");
    expect(control(view).disabled).toBe(false);
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "the screen could not be given back",
    );
    expect(view.container.querySelector(".screen__control")?.textContent).toBe(
      "You have the screen",
    );

    // The retry succeeds, and only the Space's word clears the control.
    fireEvent.click(control(view));
    flush();
    expect(current().screen.release).toHaveBeenCalledTimes(2);
    expect(control(view).textContent).toBe("Releasing…");
    flush(() => current().callbacks.onControl(false));
    expect(control(view).textContent).toBe("Take control");
    expect(view.container.querySelector(".screen__control")?.textContent).toBe("Watching");
    expect(view.container.querySelector(".screen__note--error")).toBeNull();
  });

  it("shows a refused claim instead of claiming the screen", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    fireEvent.click(control(view));
    flush(() => current().callbacks.onError("another viewer is using this screen"));
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "another viewer is using this screen",
    );
    // The reader asks again; nothing retries in the background.
    expect(control(view).textContent).toBe("Take control");
    expect(control(view).disabled).toBe(false);
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
  });

  it("words a refused screen by its code and keeps an unknown message", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    const note = () => view.container.querySelector(".screen__note")?.textContent ?? "";
    const cases = [
      ["no_screen", "This Computer has no screen."],
      ["offline", "The Computer is offline."],
      ["moved", "The Bot moved to another Computer. Open its screen from the Chat again."],
      ["not_taking_work", "The Computer is not taking new work. Try again in a moment."],
      ["taken", "Another viewer is using this screen."],
      ["not_started", "The screen could not be shown."],
      [
        "image_pull_failed",
        "The computer runtime image could not be downloaded. Try again in a moment.",
      ],
    ] as const;
    for (const [code, expected] of cases) {
      flush(() => current().callbacks.onError("the Space's own words", code));
      expect(note()).toContain(expected);
      expect(note()).not.toContain("the Space's own words");
    }

    // The Chinese reader gets the same mapping in their own language, not the
    // Space's English message.
    flush(() => setLocale("zh-CN"));
    flush(() => current().callbacks.onError("the Space's own words", "image_pull_failed"));
    expect(note()).toContain("运行环境镜像下载失败，请稍后重试。");
    expect(note()).not.toContain("the Space's own words");

    // An older Space, or a code this client does not know yet, keeps the
    // Space's message rather than hiding the reason.
    flush(() => current().callbacks.onError("the screen did not start", "future_code"));
    expect(note()).toContain("the screen did not start");
  });

  it("claims as soon as the picture is live after a takeover was accepted", async () => {
    const claimed = vi.fn();
    const _view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} claim onClaimed={claimed} />
    ));
    // Nothing is claimed before there is a picture to type on.
    expect(current().screen.claim).not.toHaveBeenCalled();
    live();
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
    flush(() => current().callbacks.onControl(true));
    expect(claimed).toHaveBeenCalledTimes(1);
  });

  it("gives the screen back when it closes while holding it", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onControl(true));
    view.unmount();
    expect(current().screen.release).toHaveBeenCalledTimes(1);
    expect(current().screen.close).toHaveBeenCalledTimes(1);
  });

  it("retries a screen that failed to start", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    flush(() => current().callbacks.onState("failed", "the screen did not start"));
    expect(view.container.textContent).toContain("The screen could not be shown.");
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(2));
    expect(current().screen.close).not.toHaveBeenCalled();
  });

  it("closes the panel with its own button", () => {
    const onClose = vi.fn();
    const view = render(() => <ScreenPanel bot="b1" onClose={onClose} />);
    fireEvent.click(button(view, "screen__close"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

// The wait before the picture: the panel first names what the Chat's Computer
// record says, then what the Space reports as it brings the screen up.
describe("the screen panel's starting note", () => {
  const asleep = { kind: "hosted", screen: true, asleep: true, starting: false } as Computer;
  const awake = { kind: "hosted", screen: true, asleep: false, starting: false } as Computer;
  // A Local Computer's display already runs on that machine; its watch has no
  // Hosted wake to describe, whether or not the daemon allows control.
  const local = {
    kind: "local",
    screen: true,
    supports_local_control: true,
    asleep: false,
    starting: false,
  } as Computer;

  it("names the stage the Space reports before the picture arrives", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    // Without the Chat's Computer, the panel keeps one honest generic note.
    expect(note(view)).toBe("The screen is starting…");
    flush(() => current().callbacks.onPhase?.("waking"));
    expect(note(view)).toBe("Waking up the computer…");
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");
    flush(() => current().callbacks.onPhase?.("pulling_image"));
    expect(note(view)).toBe("Downloading the computer runtime image for the first time…");

    // The picture replaces the note entirely.
    live();
    expect(view.container.querySelector(".screen__note")).toBeNull();
  });

  it("starts from the Computer's own state before any phase frame", () => {
    const sleeping = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={asleep} />);
    expect(note(sleeping)).toBe("Waking up the computer…");
    sleeping.unmount();

    const running = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={awake} />);
    expect(note(running)).toBe("Starting the Hosted Computer and browser…");
    running.unmount();
  });

  it("says the Workspace is restoring before the picture, whatever stage arrives", () => {
    const restoring = {
      kind: "hosted",
      screen: true,
      asleep: false,
      starting: true,
      restoring: true,
    } as Computer;
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={restoring} />);
    expect(note(view)).toBe("Restoring workspace…");
    // The Space's ordinary wake and desktop stages do not replace the restore
    // note while the record still says the Workspace is restoring.
    flush(() => current().callbacks.onPhase?.("waking"));
    expect(note(view)).toBe("Restoring workspace…");
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Restoring workspace…");

    flush(() => setLocale("zh-CN"));
    expect(note(view)).toBe("正在恢复工作区…");
    live();
    expect(view.container.querySelector(".screen__note")).toBeNull();
  });

  it("keeps the ordinary waking note when restoring is absent", () => {
    const starting = {
      kind: "hosted",
      screen: true,
      asleep: false,
      starting: true,
    } as Computer;
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={starting} />);
    expect(note(view)).toBe("Waking up the computer…");
  });

  it("keeps the generic note for a Local Computer's own running display", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={local} />);
    // A controllable remote Local watch attaches to a display that is already
    // up, so it must not claim the Hosted desktop is starting.
    expect(note(view)).toBe("The screen is starting…");

    // A Space that does report a stage still updates the note, whatever kind of
    // Computer the panel watches.
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");

    live();
    expect(view.container.querySelector(".screen__overlay")).toBeNull();
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Live");
  });

  it("returns to the Computer's state when the panel reconnects", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={asleep} />);
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");

    flush(() => current().callbacks.onState("failed", "the screen did not start"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(2));
    expect(note(view)).toBe("Waking up the computer…");
  });

  it("keeps the read-only note for a Local watch that starts", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} readOnly computer={local} />
    ));
    expect(note(view)).toBe("Starting read-only viewing…");
    // A Local watch never wakes a Computer of the viewer's, so the Hosted
    // stages do not replace its own note.
    flush(() => current().callbacks.onPhase?.("waking"));
    expect(note(view)).toBe("Starting read-only viewing…");
  });
});

// The reader's own view of the picture: fit, zoom, and the difference between
// the card and a phone's room. The frame's size is set on the element because
// jsdom has no layout; a resize then measures it as a browser would.
function sizeViewport(view: ReturnType<typeof render>, width: number, height: number) {
  const viewport = view.container.querySelector<HTMLElement>(".screen__viewport");
  if (!viewport) throw new Error("no screen viewport in the panel");
  Object.defineProperty(viewport, "clientWidth", { configurable: true, value: width });
  Object.defineProperty(viewport, "clientHeight", { configurable: true, value: height });
  window.dispatchEvent(new Event("resize"));
  flush();
}

describe("the screen's own view", () => {
  it("fits the whole display and steps the zoom with its controls", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    sizeViewport(view, 390, 640);
    flush();

    expect(button(view, "screen__fit").textContent).toBe("Fit");
    expect(button(view, "screen__fit").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Zoom out").disabled).toBe(true);

    fireEvent.click(ariaButton(view, "Zoom in"));
    flush();
    // 1280 display pixels into 390 CSS pixels fit at about 30%; one step is
    // 1.5 times that, and the label says how much of the display is shown.
    expect(button(view, "screen__fit").textContent).toBe("46%");
    expect(button(view, "screen__fit").getAttribute("aria-pressed")).toBe("false");
    expect(button(view, "screen__fit").getAttribute("aria-label")).toContain("46%");
    expect(ariaButton(view, "Zoom out").disabled).toBe(false);

    fireEvent.click(ariaButton(view, "Zoom out"));
    flush();
    expect(button(view, "screen__fit").textContent).toBe("Fit");
    expect(button(view, "screen__fit").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Zoom out").disabled).toBe(true);

    fireEvent.click(ariaButton(view, "Zoom in"));
    flush();
    fireEvent.click(button(view, "screen__fit"));
    flush();
    expect(button(view, "screen__fit").textContent).toBe("Fit");
  });

  it("gives a phone a full-viewport room with Back and no card close", () => {
    const view = render(() => <ScreenPanel bot="b1" botName="Karl" onClose={() => {}} immersive />);
    live();
    expect(view.container.querySelector(".screen--room")).not.toBeNull();
    expect(view.container.querySelector(".screen__close")).toBeNull();
    expect(view.container.querySelector(".screen__title")?.textContent).toBe("Karl's screen");
    expect(ariaButton(view, "Back to the Chat")).toBeTruthy();
    expect(view.container.querySelector(".screen__tools")).not.toBeNull();

    view.unmount();
  });

  it("expands the wider card to the whole client and collapses it again", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    expect(view.container.querySelector(".screen--expanded")).toBeNull();

    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    expect(view.container.querySelector(".screen--expanded")).not.toBeNull();
    expect(ariaButton(view, "Exit full screen")).toBeTruthy();

    fireEvent.click(ariaButton(view, "Exit full screen"));
    flush();
    expect(view.container.querySelector(".screen--expanded")).toBeNull();
  });
});

// The keyboard, the hidden text field, and the phone's extended key row: what
// the Space's capabilities allow, where focus goes, and what reaches the Bot.
describe("the screen panel's text input", () => {
  it("shows paste and keyboard controls only when the Space offers text input", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    // Touch before control keeps the desktop auto-focus out of the way.
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__paste")).toBeNull();
    expect(view.container.querySelector(".screen__keyboard")).toBeNull();

    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();
    expect(view.container.querySelector(".screen__keyboard")).not.toBeNull();

    pointerEvent(root, "pointerdown", "mouse");
    expect(view.container.querySelector(".screen__keyboard")).toBeNull();
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();

    // A reconnect forgets what the previous connection offered.
    flush(() => current().callbacks.onState("failed", "the screen did not start"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(2));
    live();
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__paste")).toBeNull();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();
  });

  it("opens the key row from the phone keyboard button and sends Esc", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__keys")).toBeNull();

    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const bridge = view.container.querySelector(".screen__ime-bridge");
    expect(bridge).not.toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(view.container.querySelector(".screen__foot")).toBeNull();
    const keys = view.container.querySelector(".screen__keys");
    expect(keys?.getAttribute("role")).toBe("toolbar");
    expect(keys?.getAttribute("aria-label")).toBe("Screen keys");
    expect(ariaButton(view, "Ctrl").getAttribute("aria-pressed")).toBe("false");
    expect(() => ariaButton(view, "Cmd")).toThrow();

    flush(() => current().callbacks.onCapabilities?.(capabilities("macos")));
    expect(ariaButton(view, "Cmd")).toBeTruthy();

    current().screen.send.mockClear();
    fireEvent.click(ariaButton(view, "Esc"));
    flush();
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "key", keysym: 0xff1b, pressed: true },
      { kind: "key", keysym: 0xff1b, pressed: false },
    ]);

    // A modifier toggles for one key, and a double click locks it.
    current().screen.send.mockClear();
    fireEvent.click(ariaButton(view, "Ctrl"));
    flush();
    expect(ariaButton(view, "Ctrl").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Ctrl").className).toContain("screen__key--on");
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 0xffe3,
      pressed: true,
    });
    fireEvent.dblClick(ariaButton(view, "Ctrl"));
    flush();
    expect(ariaButton(view, "Ctrl").className).toContain("screen__key--locked");

    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
    expect(document.activeElement).not.toBe(bridge);
  });

  it("pastes the clipboard and reports a refused clipboard in the reader's language", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));

    stubClipboard(() => Promise.resolve("typed elsewhere"));
    fireEvent.click(ariaButton(view, "Paste to screen"));
    await waitFor(() =>
      expect(current().screen.send).toHaveBeenCalledWith({
        kind: "text",
        text: "typed elsewhere",
      }),
    );
    expect(view.container.querySelector(".screen__note--error")).toBeNull();

    flush(() => setLocale("zh-CN"));
    stubClipboard(() => Promise.reject(new Error("denied")));
    fireEvent.click(button(view, "screen__paste"));
    await waitFor(() =>
      expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
        "无法粘贴到屏幕，请重新复制文本后再试。",
      ),
    );
    // The session stays live and the screen stays controlled.
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
    expect(view.container.querySelector(".screen__overlay")).toBeNull();
  });

  it("focuses the bridge on a desktop takeover and leaves it on Ctrl+Alt+Escape", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).toBe(bridge);

    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    expect(document.activeElement).not.toBe(bridge);
    expect(document.activeElement).toBe(button(view, "screen__close"));
    // The escape hatch belongs to the panel; the desktop never sees the key.
    expect(current().screen.send).not.toHaveBeenCalled();
  });

  it("hands the first physical key to the bridge on a touch takeover", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).not.toBe(bridge);
    current().screen.send.mockClear();

    // Typing in another editable field is not hijacked.
    const outside = document.createElement("input");
    document.body.append(outside);
    outside.focus();
    fireEvent.keyDown(outside, { key: "b", code: "KeyB" });
    expect(document.activeElement).toBe(outside);
    expect(current().screen.send).not.toHaveBeenCalled();
    outside.remove();

    button(view, "screen__close").focus();
    fireEvent.keyDown(document.body, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });
    fireEvent.keyUp(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: false,
    });
  });

  it("still takes Ctrl+Alt+Escape as the escape hatch before the bridge has focus", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).not.toBe(bridge);

    button(view, "screen__close").focus();
    fireEvent.keyDown(document.body, {
      key: "Escape",
      code: "Escape",
      ctrlKey: true,
      altKey: true,
    });
    flush();
    expect(document.activeElement).toBe(button(view, "screen__close"));
    expect(current().screen.send).not.toHaveBeenCalled();
  });

  it("clears an input error on the next successful key but not a release error", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");

    flush(() =>
      current().callbacks.onError("the screen did not accept that text", "text_unsupported"),
    );
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "This screen does not accept typed text.",
    );
    fireEvent.keyDown(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(view.container.querySelector(".screen__note--error")).toBeNull();

    // A release refusal is not an input error; typing must not hide it.
    flush(() => current().callbacks.onError("the screen could not be given back"));
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "the screen could not be given back",
    );
    fireEvent.keyDown(bridge, { key: "b", code: "KeyB" });
    flush();
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "the screen could not be given back",
    );
  });

  it("keeps the last pressed point visible when the soft keyboard shrinks the frame", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    for (let step = 0; step < 3; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    const stage = () => {
      const element = view.container.querySelector<HTMLElement>(".screen__stage");
      if (!element) throw new Error("no screen stage");
      return element;
    };
    const before = stage().style.transform;
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    Object.defineProperty(canvas, "getBoundingClientRect", {
      configurable: true,
      value: () => ({
        left: 0,
        top: 0,
        width: 1280,
        height: 800,
        right: 1280,
        bottom: 800,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    // Press near the bottom of the display, then open the soft keyboard.
    pointerEvent(canvas, "pointerdown", "touch", 640, 780);
    pointerEvent(canvas, "pointerup", "touch", 640, 780);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    const beforeShrink = stage().style.transform;

    sizeViewport(view, 390, 300);
    flush();
    const after = stage().style.transform;
    expect(after).not.toBe(beforeShrink);
    const y = Number(after.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px,\s*0(?:px)?\)/)?.[1]);
    expect(y).toBeLessThan(-400);

    // Hiding the keyboard puts the view the keyboard interrupted back.
    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    sizeViewport(view, 390, 640);
    flush();
    expect(stage().style.transform).toBe(before);
  });
});

// The reader's saved login entries reach a controlled screen as entry names
// and field titles only; the Space unseals and injects the value itself.
describe("the screen's Vault blind fill", () => {
  it("offers only usable login entries behind the capability and never shows values", () => {
    const entries = [
      vaultEntry(),
      vaultEntry({
        entry: "e2",
        name: "ops-ssh",
        label: "Bastion SSH",
        template: "ssh",
        values: { host: "10.0.0.5", username: "ops", password: "ssh-secret" },
      }),
    ];
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={entries} />);
    live();
    // No capability and no control: no Vault button yet.
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, false)));
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));

    const vaultButton = button(view, "screen__vault-btn");
    expect(vaultButton.getAttribute("aria-label")).toBe("Vault");
    fireEvent.click(vaultButton);
    flush();
    const picker = view.container.querySelector(".screen__vault");
    expect(picker?.getAttribute("role")).toBe("dialog");
    expect(picker?.getAttribute("aria-label")).toBe("Fill from Vault");
    const text = picker?.textContent ?? "";
    expect(text).toContain("Corp login");
    expect(text).toContain("Site");
    expect(text).toContain("Username");
    expect(text).toContain("Password");
    // The other template is not a login and offers nothing; no saved value
    // ever reaches the panel.
    expect(text).not.toContain("Bastion SSH");
    expect(text).not.toContain("ada");
    expect(text).not.toContain("hunter2-secret");
    expect(text).not.toContain("intranet.example");
    expect(text).not.toContain("10.0.0.5");
    expect(view.container.textContent).not.toContain("hunter2-secret");

    fireEvent.click(ariaButton(view, "Fill Password from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledTimes(1);
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "password");
    expect(view.container.querySelector(".screen__vault")).toBeNull();
  });

  it("hides the Vault button when no entry can fill a single-line field", () => {
    const custom = vaultEntry({
      template: "custom",
      schema: {
        type: "object",
        fields: [
          {
            key: "note",
            title: "Note",
            type: "string",
            format: "multiline",
          },
        ],
        required: [],
      },
    });
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[custom]} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    view.unmount();

    const none = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    expect(none.container.querySelector(".screen__vault-btn")).toBeNull();
  });

  it("reads the user's logins when the Chat has not loaded the Vault yet", async () => {
    const commands = {
      command: vi.fn(async () => ({ entries: [vaultEntry()], requests: [] })),
    } as unknown as Commands;
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} commands={commands} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    await waitFor(() => expect(view.container.querySelector(".screen__vault-btn")).not.toBeNull());
    expect(commands.command).toHaveBeenCalledWith("vault_list", {});
    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.container.querySelector(".screen__vault")?.textContent).toContain("Corp login");
    expect(view.container.textContent).not.toContain("hunter2-secret");
  });

  it("closes the picker on Escape or an outside press without filling", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");

    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.container.querySelector(".screen__vault")).not.toBeNull();
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Fill Site from Corp login");
    fireEvent.keyDown(document.body, { key: "Escape" });
    flush();
    expect(view.container.querySelector(".screen__vault")).toBeNull();
    expect(current().screen.vaultFill).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(bridge);

    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.container.querySelector(".screen__vault")).not.toBeNull();
    const outside = new Event("pointerdown", { bubbles: true, cancelable: true });
    document.body.dispatchEvent(outside);
    flush();
    expect(view.container.querySelector(".screen__vault")).toBeNull();
    expect(current().screen.vaultFill).not.toHaveBeenCalled();
  });

  it("offers the Vault key from the keyboard accessory row and returns to typing", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const vaultKey = ariaButton(view, "Vault");
    expect(vaultKey.className).toContain("screen__vault-key");
    fireEvent.click(vaultKey);
    flush();
    expect(view.container.querySelector(".screen__vault")).not.toBeNull();
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");
    // The soft keyboard was open before the picker; closing returns to it.
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    expect(document.activeElement).toBe(bridge);
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
  });

  it("words the Vault errors and clears a failed fill on the next key", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    const banner = () => view.container.querySelector(".screen__note--error")?.textContent ?? "";

    flush(() => current().callbacks.onError("the Space's own words", "not_controlling"));
    expect(banner()).toContain(
      "You no longer have the screen. Take control again to keep using it.",
    );
    expect(banner()).not.toContain("the Space's own words");

    flush(() => current().callbacks.onError("the Space's own words", "vault_fill_failed"));
    expect(banner()).toContain("Could not fill that saved credential. Try again.");
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    fireEvent.keyDown(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(view.container.querySelector(".screen__note--error")).toBeNull();

    flush(() => setLocale("zh-CN"));
    flush(() => current().callbacks.onError("the Space's own words", "vault_fill_failed"));
    expect(banner()).toContain("无法填入已保存的凭据，请重试。");
  });
});

// The desktop footer's zoom capsule and Keys popover.
describe("the screen's desktop controls", () => {
  it("toggles the zoom capsule between Fit and 100% (1:1)", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    sizeViewport(view, 390, 640);
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const capsule = () => button(view, "screen__fit");
    expect(capsule().textContent).toBe("Fit");
    expect(capsule().getAttribute("aria-label")).toBe("Show the screen at 100%");

    fireEvent.click(capsule());
    flush();
    expect(capsule().textContent).toBe("100%");
    expect(capsule().getAttribute("aria-pressed")).toBe("false");
    expect(capsule().getAttribute("aria-label")).toBe("Fit the screen to the window");
    expect(Number(stage().match(/scale\(([\d.]+)\)/)?.[1])).toBeCloseTo(1, 4);

    // A second press returns to the whole display.
    fireEvent.click(capsule());
    flush();
    expect(capsule().textContent).toBe("Fit");
    expect(capsule().getAttribute("aria-pressed")).toBe("true");
    expect(Number(stage().match(/scale\(([\d.]+)\)/)?.[1])).toBeCloseTo(390 / 1280, 4);
  });

  it("tucks the advanced keys into a desktop popover that closes without sending Escape", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    const toggle = button(view, "screen__keys-btn");
    expect(toggle.getAttribute("aria-label")).toBe("Keys");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector(".screen__keypad")).toBeNull();

    fireEvent.click(toggle);
    flush();
    const popover = view.container.querySelector(".screen__keys-pop");
    expect(popover?.getAttribute("role")).toBe("dialog");
    expect(popover?.textContent).toContain("Esc");
    expect(popover?.textContent).toContain("Tab");
    expect(popover?.textContent).toContain("Paste to screen");
    expect(popover?.textContent).not.toContain("Hide keyboard");
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Esc");

    current().screen.send.mockClear();
    fireEvent.click(ariaButton(view, "Esc"));
    flush();
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "key", keysym: 0xff1b, pressed: true },
      { kind: "key", keysym: 0xff1b, pressed: false },
    ]);
    // The popover stays open for another key, and Escape closes it without
    // reaching the desktop.
    expect(view.container.querySelector(".screen__keys-pop")).not.toBeNull();
    current().screen.send.mockClear();
    fireEvent.keyDown(document.body, { key: "Escape" });
    flush();
    expect(view.container.querySelector(".screen__keys-pop")).toBeNull();
    expect(current().screen.send).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(bridge);
  });

  it("shows the takeover notice for a moment and then fades it", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onControl(true));
      expect(view.container.querySelector(".screen__takeover")?.textContent).toBe(
        "You have the screen · Esc to exit",
      );
      vi.advanceTimersByTime(2500);
      flush();
      expect(view.container.querySelector(".screen__takeover")).toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });
});

function touchControlled(view: ReturnType<typeof render>) {
  const root = view.container.querySelector(".screen");
  if (!root) throw new Error("no screen panel");
  pointerEvent(root, "pointerdown", "touch");
  flush(() => current().callbacks.onControl(true));
}

// The phone's two touch languages, their overlays, and the direct-touch edge
// scroll strip.
describe("the phone's touch modes and overlays", () => {
  it("switches direct touch and trackpad, clearing the old mode's cursor", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    expect(view.container.querySelector(".screen__mode")?.getAttribute("aria-label")).toBe(
      "Touch mode",
    );
    expect(ariaButton(view, "Direct touch").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Trackpad").getAttribute("aria-pressed")).toBe("false");
    expect(view.container.querySelector(".screen__edge-scroll")).not.toBeNull();

    // Direct touch's scroll switch is a toggle and changes what the adapter
    // reads.
    expect(ariaButton(view, "Scroll mode").getAttribute("aria-pressed")).toBe("false");
    fireEvent.click(ariaButton(view, "Scroll mode"));
    flush();
    expect(ariaButton(view, "Scroll mode").getAttribute("aria-pressed")).toBe("true");
    expect(inputOptions().scrollMode?.()).toBe(true);
    expect(inputOptions().touchMode?.()).toBe("direct");

    sizeViewport(view, 390, 640);
    flush();
    flush(() => inputOptions().onCursor?.({ x: 100, y: 50 }));
    // Direct touch has no virtual cursor.
    expect(view.container.querySelector(".screen__cursor")).toBeNull();

    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
    expect(inputOptions().touchMode?.()).toBe("trackpad");
    expect(ariaButton(view, "Trackpad").getAttribute("aria-pressed")).toBe("true");
    // Trackpad ends the direct-only scroll mode and edge strip.
    expect(inputOptions().scrollMode?.()).toBe(false);
    expect(view.container.querySelector(".screen__scroll")).toBeNull();
    expect(view.container.querySelector(".screen__edge-scroll")).toBeNull();
    // The mode switch asks the adapter for its centre cursor; the panel's own
    // overlay cleanup must not wipe it after the flush.
    expect(view.container.querySelector(".screen__cursor")).not.toBeNull();

    flush(() => inputOptions().onCursor?.({ x: 100, y: 50 }));
    const cursor = view.container.querySelector<SVGElement>(".screen__cursor");
    if (!cursor) throw new Error("no virtual cursor");
    const points = [...(cursor.style.transform ?? "").matchAll(/(-?[\d.]+)px/g)].map((match) =>
      Number(match[1]),
    );
    // 1280x800 fits into 390x640 at 0.3046875; display point (100, 50) maps
    // through the current transform.
    expect(points[0]).toBeCloseTo(100 * (390 / 1280), 2);
    expect(points[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 50 * (390 / 1280), 2);

    // Going back to direct touch clears the cursor and restores the strip.
    fireEvent.click(ariaButton(view, "Direct touch"));
    flush();
    expect(view.container.querySelector(".screen__cursor")).toBeNull();
    expect(view.container.querySelector(".screen__edge-scroll")).not.toBeNull();
  });

  it("renders click ripples and the long-press ring, then clears them", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      touchControlled(view);
      sizeViewport(view, 390, 640);
      flush();

      flush(() => inputOptions().onRipple?.({ kind: "left", x: 100, y: 50 }));
      const ripple = view.container.querySelector<HTMLElement>(".screen__ripple");
      expect(ripple).not.toBeNull();
      const placed = [...(ripple?.style.transform ?? "").matchAll(/(-?[\d.]+)px/g)].map((match) =>
        Number(match[1]),
      );
      expect(placed[0]).toBeCloseTo(100 * (390 / 1280), 2);
      expect(placed[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 50 * (390 / 1280), 2);
      expect(view.container.querySelector(".screen__ripple-ring")).not.toBeNull();
      vi.advanceTimersByTime(600);
      flush();
      expect(view.container.querySelector(".screen__ripple")).toBeNull();

      flush(() => inputOptions().onLongPress?.({ progress: 0.5, x: 200, y: 100 }));
      expect(view.container.querySelector(".screen__longpress")).not.toBeNull();
      const bar = view.container.querySelector(".screen__longpress-bar");
      expect(Number(bar?.getAttribute("stroke-dashoffset"))).toBeCloseTo(Math.PI * 16, 1);
      flush(() => inputOptions().onLongPress?.(null));
      expect(view.container.querySelector(".screen__longpress")).toBeNull();

      // Losing control drops whatever touch overlay was still on the picture.
      flush(() => inputOptions().onRipple?.({ kind: "right", x: 200, y: 100 }));
      flush(() => inputOptions().onLongPress?.({ progress: 0.25, x: 200, y: 100 }));
      expect(view.container.querySelector(".screen__ripple")).not.toBeNull();
      flush(() => current().callbacks.onControl(false));
      expect(view.container.querySelector(".screen__ripple")).toBeNull();
      expect(view.container.querySelector(".screen__longpress")).toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("turns a vertical drag on the right-edge strip into wheel turns", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    expect(strip.tagName).toBe("BUTTON");
    expect(strip.getAttribute("aria-label")).toBe("Scroll the screen");
    current().screen.send.mockClear();

    const drag = (type: string, y: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "touch",
        pointerId: 7,
        clientX: 380,
        clientY: y,
      })) {
        Object.defineProperty(event, name, { value });
      }
      strip.dispatchEvent(event);
      flush();
    };
    drag("pointerdown", 100);
    drag("pointermove", 60);
    drag("pointermove", 20);
    drag("pointerup", 20);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "wheel", delta: 1 },
      { kind: "wheel", delta: 1 },
    ]);

    current().screen.send.mockClear();
    fireEvent.keyDown(strip, { key: "ArrowDown" });
    expect(current().screen.send).toHaveBeenCalledWith({ kind: "wheel", delta: 1 });
  });

  it("forgets an edge drag interrupted by a mode switch", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const drag = (strip: HTMLElement, type: string, y: number) => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "touch",
        pointerId: 7,
        clientX: 380,
        clientY: y,
      })) {
        Object.defineProperty(event, name, { value });
      }
      strip.dispatchEvent(event);
      flush();
    };
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    drag(strip, "pointerdown", 100);
    drag(strip, "pointermove", 60);
    current().screen.send.mockClear();
    // Hiding the strip mid-drag does not leave the old pointer armed.
    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
    fireEvent.click(ariaButton(view, "Direct touch"));
    flush();
    const restored = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!restored) throw new Error("no restored edge scroll strip");
    drag(restored, "pointerdown", 100);
    drag(restored, "pointermove", 60);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "wheel", delta: 1 },
    ]);
  });
});

// Short landscape phones float the chrome as pills that collapse to an edge
// handle; the state follows the media query without a reload.
function stubMatchMedia(matchesFor: (query: string) => boolean) {
  const listeners = new Map<string, Set<(event: MediaQueryListEvent) => void>>();
  const queries = new Map<string, MediaQueryList>();
  const previous = Object.getOwnPropertyDescriptor(window, "matchMedia");
  const impl = (query: string): MediaQueryList => {
    const existing = queries.get(query);
    if (existing) return existing;
    const set = new Set<(event: MediaQueryListEvent) => void>();
    listeners.set(query, set);
    const mql = {
      get matches() {
        return matchesFor(query);
      },
      media: query,
      onchange: null,
      addEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
        set.add(listener);
      },
      removeEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
        set.delete(listener);
      },
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    } as unknown as MediaQueryList;
    queries.set(query, mql);
    return mql;
  };
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: impl,
  });
  return {
    fire() {
      for (const [query, set] of listeners) {
        for (const listener of [...set]) {
          listener({ matches: matchesFor(query), media: query } as MediaQueryListEvent);
        }
      }
    },
    restore() {
      if (previous) Object.defineProperty(window, "matchMedia", previous);
      else Reflect.deleteProperty(window, "matchMedia");
    },
  };
}

describe("the landscape phone's floating chrome", () => {
  it("collapses the pills to an edge handle and follows the media query", () => {
    let landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      expect(view.container.querySelector(".screen--compact")).not.toBeNull();
      expect(view.container.querySelector(".screen__chrome-toggle")).not.toBeNull();

      fireEvent.click(button(view, "screen__chrome-toggle"));
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      const handle = button(view, "screen__handle");
      expect(handle.getAttribute("aria-label")).toBe("Show controls");
      expect(handle.getAttribute("aria-expanded")).toBe("false");

      fireEvent.click(handle);
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__chrome-toggle")).not.toBeNull();

      // Turning back to portrait drops the floating chrome and its toggle.
      landscape = false;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--compact")).toBeNull();
      expect(view.container.querySelector(".screen__chrome-toggle")).toBeNull();
      view.unmount();
    } finally {
      media.restore();
    }
  });
});

// Local pan inertia and trackpad edge auto-pan run on animation frames; the
// tests step those frames by hand so the timing is deterministic.
function stubFrames() {
  const frames = new Map<number, FrameRequestCallback>();
  let next = 0;
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
    next += 1;
    frames.set(next, callback);
    return next;
  });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => {
    frames.delete(id);
  });
  return {
    pending: () => frames.size,
    step(now: number) {
      const queued = [...frames.values()];
      frames.clear();
      for (const callback of queued) callback(now);
    },
    restore() {
      vi.unstubAllGlobals();
    },
  };
}

describe("the screen's local motion", () => {
  it("glides a released pan with inertia until it stops", () => {
    const frames = stubFrames();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      sizeViewport(view, 390, 640);
      flush();
      // Zoom in so the watched picture can pan.
      for (let step = 0; step < 3; step += 1) {
        fireEvent.click(ariaButton(view, "Zoom in"));
        flush();
      }
      const stage = () =>
        view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
      const before = stage();
      flush(() => inputOptions().onPanEnd?.({ x: 1, y: 0 }));
      expect(frames.pending()).toBeGreaterThan(0);
      frames.step(16);
      flush();
      expect(stage()).not.toBe(before);
      // The glide ends on its own, at the clamp or when the speed dies.
      let guard = 0;
      while (frames.pending() > 0 && guard < 200) {
        guard += 1;
        frames.step(16 * (guard + 1));
        flush();
      }
      expect(frames.pending()).toBe(0);
      // A new press cancels any glide still pending.
      flush(() => inputOptions().onPanEnd?.({ x: -2, y: 0 }));
      expect(frames.pending()).toBeGreaterThan(0);
      const root = view.container.querySelector(".screen");
      if (!root) throw new Error("no screen panel");
      pointerEvent(root, "pointerdown", "mouse");
      flush();
      expect(frames.pending()).toBe(0);
      view.unmount();
    } finally {
      frames.restore();
    }
  });

  it("auto-pans a zoomed picture while the trackpad cursor sits at the edge", () => {
    const frames = stubFrames();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
      sizeViewport(view, 390, 640);
      flush();
      for (let step = 0; step < 3; step += 1) {
        fireEvent.click(ariaButton(view, "Zoom in"));
        flush();
      }
      const stage = () => view.container.querySelector<HTMLElement>(".screen__stage");
      const root = view.container.querySelector(".screen");
      if (!root) throw new Error("no screen panel");
      pointerEvent(root, "pointerdown", "touch");
      flush(() => current().callbacks.onControl(true));
      fireEvent.click(ariaButton(view, "Trackpad"));
      flush();
      expect(frames.pending()).toBeGreaterThan(0);

      // Put the virtual cursor at the right edge of the display.
      flush(() => inputOptions().onCursor?.({ x: 1279, y: 400 }));
      const before = stage()?.style.transform ?? "";
      frames.step(16);
      flush();
      const after = stage()?.style.transform ?? "";
      expect(after).not.toBe(before);

      // A centre cursor pushes no edge, so the picture holds still.
      flush(() => inputOptions().onCursor?.({ x: 640, y: 400 }));
      frames.step(32);
      flush();
      const centred = stage()?.style.transform ?? "";
      frames.step(48);
      flush();
      expect(stage()?.style.transform).toBe(centred);

      // Leaving trackpad stops the loop.
      fireEvent.click(ariaButton(view, "Direct touch"));
      flush();
      expect(frames.pending()).toBe(0);
      expect(view.container.querySelector(".screen__cursor")).toBeNull();
      view.unmount();
    } finally {
      frames.restore();
    }
  });
});

// Watching the Bot's screen: the action it is doing and the point it names,
// kept apart from the reader's own touch feedback and hidden under control.
describe("the watched screen's Bot intent", () => {
  it("names the running action and clears it when control starts or the action ends", () => {
    vi.useFakeTimers();
    try {
      const [activities, setActivities] = createSignal<RunActivity[]>([]);
      const view = render(() => (
        <ScreenPanel
          bot="b1"
          onClose={() => {}}
          computer={{ id: "p1" } as Computer}
          activities={activities()}
        />
      ));
      live();
      sizeViewport(view, 390, 640);
      flush();
      expect(view.container.querySelector(".screen__intent")).toBeNull();

      flush(() =>
        setActivities([
          screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: "p1" }),
        ]),
      );
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
      expect(view.container.querySelector(".screen__intent-ring")).not.toBeNull();
      const placed = ringPosition(view);
      expect(placed[0]).toBeCloseTo(100 * (390 / 1280), 2);
      expect(placed[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 50 * (390 / 1280), 2);

      // The ring clears on its own timer while the caption stays for the
      // still-running action.
      vi.advanceTimersByTime(600);
      flush();
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");

      // The Space's word that the action ended removes the caption at once.
      flush(() =>
        setActivities([
          screenActivity(
            { kind: "click", point: { x: 100, y: 50 } },
            { computer: "p1", status: "succeeded" },
          ),
        ]),
      );
      expect(view.container.querySelector(".screen__intent")).toBeNull();

      // Another kind reads its own line; taking the screen hides both signs.
      flush(() => setActivities([screenActivity({ kind: "secret" }, { computer: "p1" })]));
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe(
        "Typing a saved secret…",
      );
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      flush(() => current().callbacks.onControl(true));
      expect(view.container.querySelector(".screen__intent")).toBeNull();
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores another Computer, a read-only watch, and falls back to the followed activity", () => {
    const computer = { id: "p1" } as Computer;
    const [activities, setActivities] = createSignal<RunActivity[]>([]);
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} computer={computer} activities={activities()} />
    ));
    live();
    flush(() => setActivities([screenActivity({ kind: "type" }, { computer: "p2" })]));
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
    flush(() => setActivities([screenActivity({ kind: "type" }, { computer: "p1" })]));
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Typing…");
    view.unmount();

    // A Chat that hands only the followed Activity still names its action.
    const single = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={computer}
        activity={screenActivity({ kind: "scroll" }, { computer: "p1" })}
      />
    ));
    live();
    expect(single.container.querySelector(".screen__intent")?.textContent).toBe("Scrolling…");
    single.unmount();

    // A read-only Local watch never shows a Bot's gesture as control feedback.
    const locked = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        readOnly
        computer={computer}
        activity={screenActivity({ kind: "move" }, { computer: "p1" })}
      />
    ));
    live();
    expect(locked.container.querySelector(".screen__intent")).toBeNull();
    expect(locked.container.querySelector(".screen__intent-ring")).toBeNull();
    locked.unmount();
  });

  it("scales a picture point to a larger display and clears the ring on a view change", () => {
    vi.useFakeTimers();
    try {
      opened.display = { width: 1920, height: 1080 };
      const [activities, setActivities] = createSignal<RunActivity[]>([]);
      const view = render(() => (
        <ScreenPanel
          bot="b1"
          onClose={() => {}}
          computer={{ id: "p1" } as Computer}
          activities={activities()}
        />
      ));
      live();
      sizeViewport(view, 390, 640);
      flush();
      flush(() =>
        setActivities([
          screenActivity({ kind: "click", point: { x: 640, y: 360 } }, { computer: "p1" }),
        ]),
      );
      // The Bot's 1920x1080 display gave it a 1280x720 picture, so picture
      // point (640, 360) is the display's centre (960, 540).
      const placed = ringPosition(view);
      expect(placed[0]).toBeCloseTo(960 * (390 / 1920), 2);
      expect(placed[1]).toBeCloseTo((640 - 1080 * (390 / 1920)) / 2 + 540 * (390 / 1920), 2);
      expect(view.container.querySelector(".screen__ripple")).toBeNull();

      // Zooming the picture changes its view, so the transient ring clears
      // while the caption for the running action stays.
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
      expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
      expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
      view.unmount();
      vi.advanceTimersByTime(600);
      flush();
    } finally {
      vi.useRealTimers();
    }
  });

  it("clamps a point outside the display to its last pixel", () => {
    const [activity, setActivity] = createSignal<RunActivity | null>(null);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        activity={activity()}
      />
    ));
    live();
    sizeViewport(view, 390, 640);
    flush();
    flush(() =>
      setActivity(
        screenActivity({ kind: "move", point: { x: 5000, y: 5000 } }, { computer: "p1" }),
      ),
    );
    const placed = ringPosition(view);
    expect(placed[0]).toBeCloseTo(1279 * (390 / 1280), 2);
    expect(placed[1]).toBeCloseTo((640 - 800 * (390 / 1280)) / 2 + 799 * (390 / 1280), 2);
  });

  it("words a saved-secret fill without echoing any saved value", () => {
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        vaultEntries={[vaultEntry()]}
        activity={screenActivity({ kind: "secret" }, { computer: "p1" })}
      />
    ));
    live();
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe(
      "Typing a saved secret…",
    );
    expect(view.container.textContent).not.toContain("hunter2-secret");
    expect(view.container.textContent).not.toContain("corp-login");
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();

    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe(
      "正在输入已保存的密钥…",
    );
  });

  it("hides the intent once its Run failed or was stopped", () => {
    const [activities, setActivities] = createSignal<RunActivity[]>([]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        activities={activities()}
      />
    ));
    live();
    const running = screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: "p1" });
    flush(() => setActivities([running]));
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");

    // A failed Run can end without settling its last Action; its row still
    // says running, but the Activity is over and the ring must go.
    flush(() => setActivities([{ ...running, error: "the Provider failed" }]));
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
    flush(() => setActivities([{ ...running, error: null, stopped: true }]));
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();
  });
});

// The Screen's Computer workbench: processes and the Chat's files over a live
// watched picture, returning to the picture on control, Escape, or a lost tab.
describe("the screen's Computer workbench", () => {
  it("hides a dead entry when there is nothing to show and shows it while watching", () => {
    const empty = render(() => <ScreenPanel bot="b1" onClose={() => {}} files={{}} />);
    live();
    expect(empty.container.querySelector(".screen__workbench-toggle")).toBeNull();
    empty.unmount();

    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt") }} />
    ));
    expect(view.container.querySelector(".screen__workbench-toggle")).toBeNull();
    live();
    const toggle = button(view, "screen__workbench-toggle");
    expect(toggle.getAttribute("aria-label")).toBe("Processes and files");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.textContent).toBe("");

    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__workbench-toggle")).toBeNull();
    flush(() => current().callbacks.onControl(false));
    expect(view.container.querySelector(".screen__workbench-toggle")).not.toBeNull();
  });

  it("opens Files over the picture, hides the chrome and blurs the bridge, and returns with Screen", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt", 512) }} />
    ));
    live();
    const blur = vi.spyOn(HTMLElement.prototype, "blur");
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    const workbench = view.container.querySelector(".screen__workbench");
    expect(workbench).not.toBeNull();
    expect(workbench?.parentElement?.classList.contains("screen__viewport")).toBe(true);
    expect(view.container.querySelector("canvas")).not.toBeNull();
    expect(view.container.querySelector(".screen__chrome")).toBeNull();
    expect(view.container.querySelector(".screen__foot")).toBeNull();
    expect(blur).toHaveBeenCalled();
    expect(workbenchLabels(view)).toEqual(["Screen", "Files"]);
    expect(view.container.querySelector(".computer-files .file-card__name")?.textContent).toBe(
      "notes.txt",
    );
    expect(button(view, "screen__workbench-toggle").getAttribute("aria-label")).toBe(
      "Back to screen",
    );
    expect(button(view, "screen__workbench-toggle").getAttribute("aria-expanded")).toBe("true");

    fireEvent.click(workbenchTab(view, "Screen"));
    flush();
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    expect(view.container.querySelector(".screen__chrome")).not.toBeNull();
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
  });

  it("switches between Processes and Files while the picture stays connected", async () => {
    const { commands, command } = processCommands([processSession()]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        commands={commands}
        files={{ f1: chatFile("f1", "notes.txt") }}
      />
    ));
    live();
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("process_session_list", { computer: "p1" }),
    );
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    await waitFor(() => expect(workbenchLabels(view)).toEqual(["Screen", "Processes", "Files"]));
    expect(view.container.querySelector(".screen__workbench")).not.toBeNull();

    fireEvent.click(workbenchTab(view, "Processes"));
    flush();
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Dev server",
    );
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Background processes",
    );
    fireEvent.click(workbenchTab(view, "Files"));
    flush();
    expect(view.container.querySelector(".computer-files .file-card__name")?.textContent).toBe(
      "notes.txt",
    );
    expect(opened.screens).toHaveLength(1);
    expect(current().screen.close).not.toHaveBeenCalled();
    expect(view.container.querySelector("canvas")).not.toBeNull();
  });

  it("offers Processes only when a Computer reports them and no dead Files tab", async () => {
    const { commands } = processCommands([processSession()]);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        commands={commands}
      />
    ));
    live();
    await waitFor(() =>
      expect(view.container.querySelector(".screen__workbench-toggle")).not.toBeNull(),
    );
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    expect(workbenchLabels(view)).toEqual(["Screen", "Processes"]);
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Dev server",
    );
    expect(view.container.querySelector(".computer-files")).toBeNull();
  });

  it("returns to Screen on Escape before the room closes", () => {
    const onClose = vi.fn();
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={onClose}
        immersive
        files={{ f1: chatFile("f1", "notes.txt") }}
      />
    ));
    live();
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    expect(view.container.querySelector(".screen__workbench")).not.toBeNull();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    expect(closeShortcutLayer()).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("returns to the picture and hides the entry when the User takes the screen", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt") }} />
    ));
    live();
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    expect(view.container.querySelector(".screen__workbench")).not.toBeNull();

    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    expect(view.container.querySelector(".screen__workbench-toggle")).toBeNull();
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
    expect(view.container.querySelector(".screen__action")?.textContent).toBe("I'm done");
  });

  it("keeps the workbench entry compact across phone and desktop widths", () => {
    const previous = window.innerWidth;
    try {
      for (const width of [320, 390, 1440]) {
        Object.defineProperty(window, "innerWidth", { configurable: true, value: width });
        const view = render(() => (
          <ScreenPanel
            bot="b1"
            onClose={() => {}}
            immersive
            files={{ f1: chatFile("f1", "notes.txt") }}
          />
        ));
        live();
        const toggle = button(view, "screen__workbench-toggle");
        expect(toggle.textContent).toBe("");
        expect(
          view.container.querySelector(".screen__head .screen__workbench-toggle"),
        ).not.toBeNull();
        fireEvent.click(toggle);
        flush();
        expect(
          view.container.querySelector(".screen__viewport > .screen__workbench"),
        ).not.toBeNull();
        expect(workbenchLabels(view)).toEqual(["Screen", "Files"]);
        expect(view.container.querySelector(".screen__workbench-body")).not.toBeNull();
        view.unmount();
      }
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: previous });
    }
  });
});
