// The panel's controls: watching, taking the screen, giving it back, and the
// Space's word about who holds it. The frame buffer client is stood in, so the
// panel is checked without a picture or a browser.
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  ChatStatus,
  Commands,
  Computer,
  ComputerCapability,
  FileSummary,
  RunActivity,
  ScreenIntent,
  VaultEntry,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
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
  inputs: [] as { flush: ReturnType<typeof vi.fn> }[],
  display: { width: 1280, height: 800 },
  // noVNC sets `outline: none` inline on its canvas; a test can mimic that
  // before the panel attaches.
  inlineOutline: null as string | null,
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
      if (opened.inlineOutline !== null) canvas.style.outline = opened.inlineOutline;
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
      const adapter = actual.attachInput(canvas, send, options);
      const flush = vi.fn(() => adapter.flush());
      opened.inputs.push({ flush });
      return { ...adapter, flush };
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
    bot?: string | null;
  } = {},
): RunActivity {
  return {
    run: options.run ?? "r1",
    bot: options.bot,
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
    if (name === "background_process_list") return { sessions };
    throw new Error(`unexpected command ${name}`);
  });
  return { commands: { command } as unknown as Commands, command };
}

function hostedComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p1",
    owner: "u1",
    kind: "hosted",
    online: true,
    working_dir: "/work",
    name: "Studio Laptop",
    sharing: "exclusive",
    space: false,
    screen: true,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: false,
    supports_cwd: false,
    path_style: "posix",
    ...overrides,
  } as Computer;
}

const hostedCapability: ComputerCapability = {
  hosted_computers: true,
  limit: 3,
  used: 0,
  space_limit: 5,
  space_used: 0,
  always_on: false,
  compute_supported: true,
  compute_rate_micro_usd_per_hour: 60_000,
  compute_paused: false,
};

function restartCommands(
  options: {
    sessions?: ReturnType<typeof processSession>[];
    listError?: boolean;
    stop?: "resolve" | "reject" | "pending";
  } = {},
) {
  let releaseStop: (() => void) | null = null;
  const command = vi.fn(async (name: string) => {
    if (name === "background_process_list") {
      if (options.listError) throw new Error("the process list failed");
      return { sessions: options.sessions ?? [] };
    }
    if (name === "computer_stop") {
      if (options.stop === "reject") throw new Error("the Space refused the stop");
      if (options.stop === "pending") {
        await new Promise<void>((resolve) => {
          releaseStop = resolve;
        });
      }
      return { computer: { id: "p1" } };
    }
    throw new Error(`unexpected command ${name}`);
  });
  return {
    commands: { command } as unknown as Commands,
    command,
    releaseStop: () => releaseStop?.(),
  };
}

function restartPanel(
  options: {
    bot?: string;
    status?: ChatStatus;
    computer?: Computer;
    capability?: ComputerCapability | null;
    accountId?: string;
    readOnly?: boolean;
    claim?: boolean;
    onClaimed?: () => void;
    onClose?: () => void;
    immersive?: boolean;
    commands?: Commands;
  } = {},
) {
  return render(() => (
    <ScreenPanel
      bot={options.bot ?? "b1"}
      onClose={options.onClose ?? (() => {})}
      computer={options.computer ?? hostedComputer()}
      accountId={options.accountId ?? "u1"}
      status={options.status ?? "idle"}
      computerCapability={options.capability === undefined ? hostedCapability : options.capability}
      readOnly={options.readOnly}
      claim={options.claim}
      onClaimed={options.onClaimed}
      immersive={options.immersive}
      commands={options.commands ?? restartCommands().commands}
    />
  ));
}

function live() {
  const { callbacks } = current();
  flush(() => callbacks.onState("live", null));
}

function ariaButton(view: ReturnType<typeof render>, label: string): HTMLButtonElement {
  const found =
    view.container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`) ??
    view.baseElement.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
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
  opened.inputs.length = 0;
  opened.display = { width: 1280, height: 800 };
  opened.inlineOutline = null;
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
    const controlPill = view.container.querySelector<HTMLElement>(".screen__control");
    expect(controlPill?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      if (!controlPill) throw new Error("no control pill");
      fireEvent.mouseEnter(controlPill);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toContain(
        "the Bot is paused",
      );
      fireEvent.mouseLeave(controlPill);
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
      "You have the screen · Ctrl+Alt+Esc to release focus",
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
      "The screen could not be shown.",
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
      "The screen could not be shown.",
    );
    // The reader asks again; nothing retries in the background.
    expect(control(view).textContent).toBe("Take control");
    expect(control(view).disabled).toBe(false);
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
  });

  it("words a refused screen by its code and hides an unknown message", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    const note = () => view.container.querySelector(".screen__note")?.textContent ?? "";
    const cases = [
      ["no_screen", "This Computer has no screen."],
      ["offline", "The Computer is offline."],
      ["moved", "The Bot moved to another Computer. Open its screen from the Chat again."],
      ["not_taking_work", "The Computer is not taking new work. Try again in a moment."],
      ["taken", "Another viewer is using this screen."],
      ["not_started", "The screen could not start. Try again."],
      ["desktop_failed", "The screen could not start. Try again."],
      ["refused", "The screen could not start. Try again."],
      ["screen_disconnected", "The screen connection was interrupted. Try again."],
      ["unauthorized", "Your sign-in expired. Refresh the page and try again."],
      [
        "quota_exceeded",
        "The Hosted Computer stopped; files in its working directory are kept. After more quota is added, send a message to resume.",
      ],
      ["compute_paused", "Hosted Compute is paused. This Computer cannot wake until it resumes."],
      ["queue_exhausted", "Hosted Computers are busy and could not start right now."],
      [
        "image_pull_failed",
        "The Computer runtime image could not be downloaded. Try again in a moment.",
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

    // An older Space, or a code this client does not know yet, shows the safe
    // generic sentence and keeps the Space's raw words in the console only.
    flush(() => current().callbacks.onError("the screen did not start", "future_code"));
    expect(note()).toContain("无法显示这个屏幕。");
    expect(note()).not.toContain("the screen did not start");
    flush(() => setLocale("en-US"));
    flush(() => current().callbacks.onError("the screen did not start", "future_code"));
    expect(note()).toContain("The screen could not be shown.");
    expect(note()).not.toContain("the screen did not start");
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

describe("the screen panel's failure recovery", () => {
  const restartButton = (view: ReturnType<typeof render>) =>
    view.queryByRole<HTMLButtonElement>("button", { name: "Restart computer" });
  const retryButton = (view: ReturnType<typeof render>) =>
    view.queryByRole<HTMLButtonElement>("button", { name: "Retry" });

  it("shows only Retry first, then Restart computer after two Hosted failures", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const view = restartPanel({ status: "waiting" });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The screen connection was interrupted. Try again.");
    expect(note(view)).not.toContain("Still unable to show this screen.");
    expect(button(view, "screen__retry").textContent).toBe("Retry");
    expect(restartButton(view)).toBeNull();

    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain(
      "Still unable to show this screen. Try again, or restart this Computer (your files and logins stay saved).",
    );
    expect(button(view, "screen__retry").textContent).toBe("Retry");
    expect(restartButton(view)?.textContent).toBe("Restart computer");
    expect(warn).toHaveBeenCalledWith(
      "[neha:screen]",
      expect.objectContaining({ state: "failed", detail: "disconnected", attempt: 1 }),
    );
  });

  it("keeps Restart computer out of reach for a non-Hosted, read-only, working, or unowned Computer", async () => {
    const cases: Parameters<typeof restartPanel>[0][] = [
      { computer: hostedComputer({ kind: "local" }) },
      { readOnly: true },
      { status: "working" },
      { accountId: "u2" },
      { capability: null },
      { capability: { ...hostedCapability, always_on: true } },
    ];
    for (const options of cases) {
      const before = opened.screens.length;
      const view = restartPanel(options);
      flush(() => current().callbacks.onState("failed", "disconnected"));
      fireEvent.click(button(view, "screen__retry"));
      await waitFor(() => expect(opened.screens).toHaveLength(before + 2));
      flush(() => current().callbacks.onState("failed", "disconnected"));
      expect(restartButton(view)).toBeNull();
      expect(note(view)).toContain("The screen connection was interrupted. Try again.");
      expect(note(view)).not.toContain("Still unable to show this screen.");
      view.unmount();
    }
  });

  it("keeps transient busy failures retryable but never offers Restart computer", async () => {
    const view = restartPanel();
    const before = opened.screens.length;
    flush(() => current().callbacks.onError("the Computer is offline", "offline"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The Computer is offline.");
    expect(button(view, "screen__retry")).toBeTruthy();
    expect(restartButton(view)).toBeNull();

    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onError("the Computer is offline", "offline"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The Computer is offline.");
    expect(note(view)).not.toContain("Still unable to show this screen.");
    expect(restartButton(view)).toBeNull();
  });

  it("hides every action for terminal failures and keeps the backend message out of the view", () => {
    const cases = [
      ["no_screen", "This Computer has no screen."],
      ["moved", "The Bot moved to another Computer. Open its screen from the Chat again."],
      ["unauthorized", "Your sign-in expired. Refresh the page and try again."],
      [
        "quota_exceeded",
        "The Hosted Computer stopped; files in its working directory are kept. After more quota is added, send a message to resume.",
      ],
      ["compute_paused", "Hosted Compute is paused. This Computer cannot wake until it resumes."],
    ] as const;
    for (const [code, expected] of cases) {
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      const view = restartPanel();
      const raw = `Xvnc blacklist: ${code}`;
      flush(() => current().callbacks.onError(raw, code));
      flush(() => current().callbacks.onState("failed", "disconnected"));
      expect(note(view)).toContain(expected);
      expect(note(view)).not.toContain(raw);
      expect(retryButton(view)).toBeNull();
      expect(restartButton(view)).toBeNull();
      expect(view.queryByRole("button", { name: "Reopen" })).toBeNull();
      expect(warn).toHaveBeenCalledWith(
        "[neha:screen]",
        expect.objectContaining({
          code,
          message: raw,
          computerId: "p1",
          attempt: 0,
        }),
      );
      warn.mockRestore();
      view.unmount();
    }
  });

  it("shows the safe sentence for an unknown backend code without leaking its words", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const view = restartPanel();
    const raw = "RFB 003.003 Broken pipe while connecting to Xvnc";
    flush(() => current().callbacks.onError(raw, "future_code"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The screen could not be shown.");
    expect(note(view)).not.toContain("RFB");
    expect(note(view)).not.toContain("Xvnc");
    expect(button(view, "screen__retry")).toBeTruthy();
    expect(restartButton(view)).toBeNull();
    expect(warn).toHaveBeenCalledWith(
      "[neha:screen]",
      expect.objectContaining({ code: "future_code", message: raw }),
    );
  });

  it("shows Reopen after a clean close and reopens the connection", async () => {
    const view = restartPanel();
    const before = opened.screens.length;
    live();
    flush(() => current().callbacks.onState("closed", null));
    expect(note(view)).toContain("The screen ended.");
    const reopen = button(view, "screen__retry");
    expect(reopen.textContent).toBe("Reopen");
    expect(restartButton(view)).toBeNull();
    fireEvent.click(reopen);
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    expect(note(view)).toContain("Starting the Hosted Computer and browser…");
  });

  it("resets the failure streak when the picture is live again", async () => {
    const view = restartPanel();
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    live();
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).toBeNull();
    expect(note(view)).toContain("The screen connection was interrupted. Try again.");
    expect(note(view)).not.toContain("Still unable to show this screen.");
  });

  it("resets the failure streak when the Bot changes", async () => {
    const [bot, setBot] = createSignal("b1");
    const commands = restartCommands();
    const view = render(() => (
      <ScreenPanel
        bot={bot()}
        onClose={() => {}}
        computer={hostedComputer()}
        accountId="u1"
        status="idle"
        computerCapability={hostedCapability}
        commands={commands.commands}
      />
    ));
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).not.toBeNull();

    setBot("b2");
    flush();
    expect(opened.screens).toHaveLength(before + 2);
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).toBeNull();
    expect(note(view)).not.toContain("Still unable to show this screen.");
  });

  it("keeps the takeover claim through Retry and Restart computer", async () => {
    const claimed = vi.fn();
    const commands = restartCommands();
    const view = restartPanel({ claim: true, onClaimed: claimed, commands: commands.commands });
    const before = opened.screens.length;
    flush(() => current().callbacks.onError("the desktop failed", "desktop_failed"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    live();
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
    expect(claimed).not.toHaveBeenCalled();
    view.unmount();

    const restartClaimed = vi.fn();
    const restart = restartCommands();
    const restartView = restartPanel({
      claim: true,
      onClaimed: restartClaimed,
      commands: restart.commands,
    });
    const restartBefore = opened.screens.length;
    flush(() => current().callbacks.onError("the desktop failed", "desktop_failed"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(restartView, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(restartBefore + 1));
    flush(() => current().callbacks.onError("the desktop failed", "desktop_failed"));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(restartView, "screen__restart"));
    await waitFor(() => expect(opened.screens).toHaveLength(restartBefore + 2));
    live();
    await waitFor(() => expect(current().screen.claim).toHaveBeenCalledTimes(1));
    expect(restartClaimed).not.toHaveBeenCalled();
  });

  it("keeps a connection-level error that arrives on a live screen", () => {
    const cases = [
      ["moved", "The Bot moved to another Computer. Open its screen from the Chat again."],
      ["unauthorized", "Your sign-in expired. Refresh the page and try again."],
      ["no_screen", "This Computer has no screen."],
    ] as const;
    for (const [code, expected] of cases) {
      const view = restartPanel();
      live();
      flush(() => current().callbacks.onError("the Space ended the watch", code));
      flush(() => current().callbacks.onState("failed", "disconnected"));
      expect(note(view)).toContain(expected);
      expect(note(view)).not.toContain("The screen connection was interrupted.");
      expect(retryButton(view)).toBeNull();
      expect(restartButton(view)).toBeNull();
      expect(view.queryByRole("button", { name: "Reopen" })).toBeNull();
      view.unmount();
    }
  });

  it("does not let a live local error replace the later disconnect failure", () => {
    const view = restartPanel();
    live();
    flush(() => current().callbacks.onError("another viewer is using this screen", "taken"));
    expect(view.getByRole("alert").textContent).toContain("Another viewer is using this screen.");
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(note(view)).toContain("The screen connection was interrupted. Try again.");
    expect(note(view)).not.toContain("Another viewer is using this screen.");
    expect(retryButton(view)).not.toBeNull();
    expect(restartButton(view)).toBeNull();
  });

  it("restarts directly when no background process is running and keeps the layout steady while restarting", async () => {
    const commands = restartCommands({ stop: "pending" });
    const view = restartPanel({ commands: commands.commands });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_list", {
        computer: "p1",
      }),
    );
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("computer_stop", { computer: "p1" }),
    );
    expect(view.queryByRole("group")).toBeNull();
    expect(button(view, "screen__retry").parentElement?.getAttribute("aria-busy")).toBe("true");
    expect(button(view, "screen__retry").disabled).toBe(true);
    expect(button(view, "screen__restart").disabled).toBe(true);
    expect(view.getByText("Restarting computer…")).toBeTruthy();
    const placeholder = view.getByText(
      "Still unable to show this screen. Try again, or restart this Computer (your files and logins stay saved).",
    );
    expect(placeholder.getAttribute("aria-hidden")).toBe("true");

    // A duplicate press cannot submit a second stop while the first is in flight.
    fireEvent.click(button(view, "screen__restart"));
    expect(commands.command.mock.calls.filter(([name]) => name === "computer_stop")).toHaveLength(
      1,
    );

    commands.releaseStop();
    await waitFor(() => expect(opened.screens).toHaveLength(before + 2));
    expect(note(view)).toContain("Starting the Hosted Computer and browser…");
    live();
    flush(() => current().callbacks.onState("failed", "disconnected"));
    expect(restartButton(view)).toBeNull();
    expect(note(view)).not.toContain("Still unable to show this screen.");
  });

  it("ignores stale check and stop promises from before closeScreen while a newer restart is in flight", async () => {
    const listResolvers: Array<(value: { sessions: never[] }) => void> = [];
    const stopSetters: Array<{ resolve: () => void; reject: (error: Error) => void }> = [];
    const command = vi.fn((name: string) => {
      if (name === "background_process_list") {
        return new Promise<{ sessions: never[] }>((resolve) => {
          listResolvers.push(resolve);
        });
      }
      if (name === "computer_stop") {
        return new Promise<void>((resolve, reject) => {
          stopSetters.push({ resolve, reject });
        });
      }
      return Promise.resolve({});
    });
    const [readOnly, setReadOnly] = createSignal(false);
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        computer={hostedComputer()}
        computerCapability={hostedCapability}
        accountId="u1"
        status="idle"
        readOnly={readOnly()}
        commands={{ command } as unknown as Commands}
        onClose={() => {}}
      />
    ));

    // Two consecutive failures make the Hosted restart button appear.
    const initialScreens = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(initialScreens + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    // First restart starts checking processes; before it resolves, closeScreen
    // runs via a readOnly toggle, invalidating the first token.
    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() => expect(listResolvers).toHaveLength(1));
    flush(() => setReadOnly(true));
    flush(() => setReadOnly(false));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    // Second restart enters checking, then stale check #1 settles.
    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() => expect(listResolvers).toHaveLength(2));
    listResolvers[0]?.({ sessions: [] });
    await Promise.resolve();
    await Promise.resolve();
    // Stale check #1 must not start computer_stop or clear restartCheckInFlight,
    // even when a subsequent failed state resets restartPhase back to idle.
    expect(stopSetters).toHaveLength(0);
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__restart"));
    expect(listResolvers).toHaveLength(2);

    // Let check #2 proceed into computer_stop #1.
    listResolvers[1]?.({ sessions: [] });
    await waitFor(() => expect(stopSetters).toHaveLength(1));

    // Close and reopen again while computer_stop #1 is still in flight, then
    // launch restart #3 into computer_stop #2.
    flush(() => setReadOnly(true));
    flush(() => setReadOnly(false));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__restart"));
    await waitFor(() => expect(listResolvers).toHaveLength(3));
    listResolvers[2]?.({ sessions: [] });
    await waitFor(() => expect(stopSetters).toHaveLength(2));

    // Stale computer_stop #1 rejects; restart #3 must stay restarting without
    // showing an error or clearing restartStopInFlight, even if a failed state
    // resets restartPhase back to idle.
    stopSetters[0]?.reject(new Error("stale failure"));
    await Promise.resolve();
    await Promise.resolve();
    expect(view.getByText("Restarting computer…")).toBeTruthy();
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__restart"));
    expect(listResolvers).toHaveLength(3);
    expect(stopSetters).toHaveLength(2);

    // Finishing the live computer_stop #2 opens a fresh screen attempt.
    const beforeRetry = opened.screens.length;
    stopSetters[1]?.resolve();
    await waitFor(() => expect(opened.screens).toHaveLength(beforeRetry + 1));
  });

  it("confirms a restart when processes run, focuses Cancel, and keeps Escape inside the card", async () => {
    const onClose = vi.fn();
    const commands = restartCommands({
      sessions: [processSession({ session_id: "s1" }), processSession({ session_id: "s2" })],
      stop: "reject",
    });
    const view = restartPanel({
      immersive: true,
      onClose,
      commands: commands.commands,
    });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    fireEvent.click(button(view, "screen__restart"));
    const card = await waitFor(() => {
      const found = view.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no restart confirmation");
      return found;
    });
    expect(card.getAttribute("role")).toBe("group");
    const title = document.getElementById(card.getAttribute("aria-labelledby") ?? "");
    const hint = document.getElementById(card.getAttribute("aria-describedby") ?? "");
    expect(title?.textContent).toBe("Stop Studio Laptop and 2 background processes?");
    expect(hint?.textContent).toBe(
      "The Hosted Computer sleeps, 2 background processes end, and its files and working directory stay saved.",
    );
    const cancel = within(card).getByRole<HTMLButtonElement>("button", { name: "Cancel" });
    const confirm = within(card).getByRole<HTMLButtonElement>("button", {
      name: "Stop and restart",
    });
    expect(cancel.textContent).toBe("Cancel");
    expect(confirm.textContent).toBe("Stop and restart");
    expect(cancel.compareDocumentPosition(confirm) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    // Escape closes only the confirmation and hands focus back to Restart computer.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.queryByRole("group")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
    await waitFor(() => expect(document.activeElement).toBe(restartButton(view)));
    // The room layer is still there for the next Escape.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();

    const failedCommands = restartCommands({
      sessions: [processSession()],
      stop: "reject",
    });
    const failed = restartPanel({ commands: failedCommands.commands });
    const failedBefore = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(failed, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(failedBefore + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(failed, "screen__restart"));
    const failedCard = await waitFor(() => {
      const found = failed.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no restart confirmation");
      return found;
    });
    fireEvent.click(within(failedCard).getByRole("button", { name: "Stop and restart" }));
    await waitFor(() => expect(note(failed)).toContain("The Computer could not be stopped."));
    expect(failed.queryByRole("group")).toBeNull();
    expect(button(failed, "screen__retry").disabled).toBe(false);
    expect(button(failed, "screen__restart").disabled).toBe(false);
    expect(opened.screens).toHaveLength(failedBefore + 1);
  });

  it("uses the unknown hint when the process list fails and confirms a restart with one process", async () => {
    const commands = restartCommands({ listError: true });
    const view = restartPanel({ commands: commands.commands });
    const before = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(before + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));

    fireEvent.click(button(view, "screen__restart"));
    const card = await waitFor(() => {
      const found = view.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no restart confirmation");
      return found;
    });
    expect(document.getElementById(card.getAttribute("aria-labelledby") ?? "")?.textContent).toBe(
      "Stop Studio Laptop?",
    );
    expect(document.getElementById(card.getAttribute("aria-describedby") ?? "")?.textContent).toBe(
      "The Hosted Computer sleeps and its files and working directory stay saved. Background processes it is running may end too.",
    );
    const cancel = within(card).getByRole<HTMLButtonElement>("button", { name: "Cancel" });
    fireEvent.click(cancel);
    flush();
    expect(view.queryByRole("group")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(restartButton(view)));

    const one = restartCommands({ sessions: [processSession()] });
    const oneView = restartPanel({ commands: one.commands });
    const oneBefore = opened.screens.length;
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(oneView, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(oneBefore + 1));
    flush(() => current().callbacks.onState("failed", "disconnected"));
    fireEvent.click(button(oneView, "screen__restart"));
    const oneCard = await waitFor(() => {
      const found = oneView.queryByRole<HTMLElement>("group");
      if (!found) throw new Error("no one-process confirmation");
      return found;
    });
    expect(
      document.getElementById(oneCard.getAttribute("aria-labelledby") ?? "")?.textContent,
    ).toBe("Stop Studio Laptop and 1 background process?");
    const confirm = within(oneCard).getByRole<HTMLButtonElement>("button", {
      name: "Stop and restart",
    });
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    await waitFor(() => expect(opened.screens).toHaveLength(oneBefore + 2));
    expect(one.command.mock.calls.filter(([name]) => name === "computer_stop")).toHaveLength(1);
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
    expect(note(view)).toBe("Restoring working directory…");
    // The Space's ordinary wake and desktop stages do not replace the restore
    // note while the record still says the Workspace is restoring.
    flush(() => current().callbacks.onPhase?.("waking"));
    expect(note(view)).toBe("Restoring working directory…");
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Restoring working directory…");

    flush(() => setLocale("zh-CN"));
    expect(note(view)).toBe("正在恢复工作目录…");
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

  it("names a queued Hosted Computer in the state pill and the wait note", () => {
    const queued: Computer = {
      kind: "hosted",
      screen: true,
      asleep: false,
      starting: true,
      queued: true,
    } as Computer;
    const [computer, setComputer] = createSignal<Computer>(queued);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} computer={computer()} />);
    expect(note(view)).toBe("Hosted Computers are busy. Waiting for a slot…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Queued");

    flush(() => setLocale("zh-CN"));
    expect(note(view)).toBe("托管电脑正忙，正在排队唤醒…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("排队中");
    flush(() => setLocale("en-US"));

    // The slot opened: the record keeps `starting` and drops `queued`, so the
    // panel returns to its ordinary waking note.
    flush(() => setComputer({ ...queued, queued: false }));
    expect(note(view)).toBe("Waking up the computer…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Starting…");

    live();
    expect(view.container.querySelector(".screen__note")).toBeNull();
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Live");
  });

  it("uses a queued phase from the Space while the wait has no picture", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    expect(note(view)).toBe("The screen is starting…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Starting…");
    flush(() => current().callbacks.onPhase?.("queued"));
    expect(note(view)).toBe("Hosted Computers are busy. Waiting for a slot…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Queued");
    // A later stage replaces the queue wait once the Space moves on.
    flush(() => current().callbacks.onPhase?.("starting_desktop"));
    expect(note(view)).toBe("Starting the Hosted Computer and browser…");
    expect(view.container.querySelector(".screen__state")?.textContent).toBe("Starting…");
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
    // The key row works without a text capability; only paste waits for it.
    expect(view.container.querySelector(".screen__paste")).toBeNull();
    expect(view.container.querySelector(".screen__keyboard")).not.toBeNull();

    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();
    expect(view.container.querySelector(".screen__keyboard")).not.toBeNull();

    pointerEvent(root, "pointerdown", "mouse");
    expect(view.container.querySelector(".screen__keyboard")).toBeNull();
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();
    expect(view.container.querySelector(".screen__keys-btn")).not.toBeNull();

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

  it("draws the paste tool and the arrow keys with their own icons", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "mouse");
    // The footer's paste tool carries a clipboard, not the copy glyph.
    expect(button(view, "screen__paste").querySelector("svg.icon use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-clipboard",
    );

    // The phone's extended key row draws arrow keys as arrows, never as the
    // bare Unicode characters that read as letter lookalikes.
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    if (!view.container.querySelector(".screen__keys")) throw new Error("no key row");
    for (const [label, name] of [
      ["Left arrow", "arrow-left"],
      ["Up arrow", "arrow-up"],
      ["Down arrow", "arrow-down"],
      ["Right arrow", "arrow-right"],
    ] as const) {
      const key = ariaButton(view, label);
      expect(key.querySelector("svg.icon use")?.getAttribute("href")).toBe(`/sprite.svg#i-${name}`);
      expect(key.textContent).toBe("");
      expect(key.getAttribute("aria-label")).toBe(label);
      expect(key.getAttribute("title")).toBeNull();
    }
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

    const close = button(view, "screen__close");
    close.focus();
    const hotkey = new KeyboardEvent("keydown", {
      key: "Escape",
      code: "Escape",
      bubbles: true,
      cancelable: true,
      ctrlKey: true,
      altKey: true,
    });
    close.dispatchEvent(hotkey);
    flush();
    expect(hotkey.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(close);
    expect(current().screen.send).not.toHaveBeenCalled();

    // The escape is in effect: a printable key no longer hands the keyboard
    // back to the bridge.
    fireEvent.keyDown(close, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(close);
    expect(current().screen.send).not.toHaveBeenCalled();
  });

  it("leaves Tab, Enter, Space, and Escape to a focused panel control on touch", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    const close = button(view, "screen__close");
    close.focus();
    current().screen.send.mockClear();

    for (const key of ["Tab", "Enter", " ", "Escape"]) {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      close.dispatchEvent(event);
      flush();
      expect(event.defaultPrevented, key).toBe(false);
      expect(document.activeElement, key).toBe(close);
      expect(current().screen.send, key).not.toHaveBeenCalled();
    }

    // A printable key still hands typing to the bridge.
    fireEvent.keyDown(close, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });

    // A modified panel key is a desktop chord, not panel navigation.
    close.focus();
    current().screen.send.mockClear();
    const chord = new KeyboardEvent("keydown", {
      key: "Tab",
      code: "Tab",
      bubbles: true,
      cancelable: true,
      ctrlKey: true,
    });
    close.dispatchEvent(chord);
    flush();
    expect(chord.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 0xff09,
      pressed: true,
    });
  });

  it("keeps the escape hatch when a mouse moves over the chrome on a mixed device", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(document.activeElement).toBe(bridge);
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);

    // The mouse crossing the chrome switches the panel to mouse behavior; the
    // escape still holds the keyboard on the panel's own control.
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointermove", "mouse");
    flush();
    expect(document.activeElement).toBe(close);
    expect(document.activeElement).not.toBe(bridge);
  });

  it("keeps the escape hatch until the reader actively returns to the picture", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(document.activeElement).toBe(bridge);
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    current().screen.send.mockClear();

    // Tab, Enter, Space, Escape, and printable keys keep the panel focus and
    // never reach the remote screen while the escape is in effect.
    for (const key of ["Tab", "Enter", " ", "Escape", "a"]) {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      close.dispatchEvent(event);
      flush();
      expect(event.defaultPrevented, key).toBe(false);
      expect(document.activeElement, key).toBe(close);
      expect(current().screen.send, key).not.toHaveBeenCalled();
    }

    // A press on the picture is an active return: the next physical key is
    // handed to the bridge again.
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    pointerEvent(canvas, "pointerdown", "touch", 640, 400);
    pointerEvent(canvas, "pointerup", "touch", 640, 400);
    current().screen.send.mockClear();
    close.focus();
    fireEvent.keyDown(close, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });

    // The keyboard button and taking control are active returns too.
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    expect(document.activeElement).toBe(close);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    expect(document.activeElement).not.toBe(bridge);
    fireEvent.keyDown(document.body, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    // Releasing and retaking control clears the escape as well.
    flush(() => current().callbacks.onControl(false));
    flush(() => current().callbacks.onControl(true));
    close.focus();
    current().screen.send.mockClear();
    fireEvent.keyDown(close, { key: "b", code: "KeyB" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 98,
      pressed: true,
    });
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
      "The screen could not be shown.",
    );
    fireEvent.keyDown(bridge, { key: "b", code: "KeyB" });
    flush();
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "The screen could not be shown.",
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
    const picker = view.baseElement.querySelector(".screen__vault");
    expect(picker?.getAttribute("role")).toBe("dialog");
    expect(picker?.getAttribute("aria-label")).toBe("Fill from Vault");
    const text = picker?.textContent ?? "";
    expect(text).toContain("Corp login");
    // The preview distinguishes same-named logins; secrets never appear.
    expect(text).toContain("ada · intranet.example");
    expect(text).toContain("Site");
    expect(text).toContain("Username");
    expect(text).toContain("Password");
    // The other template is not a login and offers nothing; no saved secret
    // ever reaches the panel.
    expect(text).not.toContain("Bastion SSH");
    expect(text).not.toContain("hunter2-secret");
    expect(text).not.toContain("10.0.0.5");
    expect(view.baseElement.textContent).not.toContain("hunter2-secret");

    fireEvent.click(ariaButton(view, "Fill Password from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledTimes(1);
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "password");
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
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
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).toContain("Corp login");
    expect(view.baseElement.textContent).not.toContain("hunter2-secret");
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
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(document.activeElement?.getAttribute("aria-label")).toBe(
      "Fill Username from Corp login",
    );
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(current().screen.vaultFill).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(bridge);

    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    const outside = new Event("pointerdown", { bubbles: true, cancelable: true });
    document.body.dispatchEvent(outside);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(current().screen.vaultFill).not.toHaveBeenCalled();
    // On a desktop an outside press returns typing focus to the bridge.
    expect(document.activeElement).toBe(bridge);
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
    expect(vaultKey.getAttribute("aria-haspopup")).toBe("dialog");
    expect(vaultKey.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(vaultKey);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(vaultKey.getAttribute("aria-expanded")).toBe("true");
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");
    expect(vaultKey.getAttribute("aria-expanded")).toBe("false");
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
    expect(banner()).toContain("无法填入已保存的凭证，请重试。");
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
    expect(view.baseElement.querySelector(".screen__keypad")).toBeNull();

    fireEvent.click(toggle);
    flush();
    const popover = view.baseElement.querySelector(".screen__keys-pop");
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
    expect(view.baseElement.querySelector(".screen__keys-pop")).not.toBeNull();
    current().screen.send.mockClear();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__keys-pop")).toBeNull();
    expect(current().screen.send).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(bridge);
  });

  it("shows the takeover notice for a moment and then fades it", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onControl(true));
      expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
        "You have the screen · Ctrl+Alt+Esc to release focus",
      );
      vi.advanceTimersByTime(2500);
      flush();
      expect(view.container.querySelector(".screen__control-notice")).toBeNull();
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
      const firstRing = view.container.querySelector(".screen__ripple-ring");
      expect(firstRing).not.toBeNull();
      // A second click inside 600ms replaces the ring node so the animation
      // replays instead of sitting finished.
      flush(() => inputOptions().onRipple?.({ kind: "left", x: 100, y: 50 }));
      const secondRing = view.container.querySelector(".screen__ripple-ring");
      expect(secondRing).not.toBeNull();
      expect(secondRing).not.toBe(firstRing);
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
  it("starts collapsed in landscape, toggles to the pills, and follows the media query", () => {
    let landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      // A room opened directly in landscape starts with the picture alone.
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      const handle = button(view, "screen__handle");
      expect(handle.getAttribute("aria-label")).toBe("Show controls");
      expect(handle.getAttribute("aria-expanded")).toBe("false");

      fireEvent.click(handle);
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__chrome-toggle")).not.toBeNull();

      fireEvent.click(button(view, "screen__chrome-toggle"));
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();

      // Turning back to portrait drops the floating chrome and its toggle.
      landscape = false;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen__chrome-toggle")).toBeNull();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__handle")).toBeNull();

      // Rotating into landscape again collapses the pills once more.
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      view.unmount();
    } finally {
      media.restore();
    }
  });

  it("opens with the chrome expanded when an error is already showing in landscape", () => {
    let landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();

      // An error reopens the pills; rotating out and back keeps them open while
      // the error is still showing.
      flush(() => current().callbacks.onError("the screen did not start"));
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      landscape = false;
      media.fire();
      flush();
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
        "The screen could not be shown.",
      );
      view.unmount();
    } finally {
      media.restore();
    }
  });

  it("focuses the edge handle when a full-screen surface opens collapsed in landscape", async () => {
    let landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      await waitFor(() => expect(document.activeElement).toBe(button(view, "screen__handle")));
      view.unmount();

      // Expanding the card while the landscape chrome is collapsed focuses the
      // handle too, because the head (and its close control) is hidden.
      landscape = false;
      const card = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      const root = card.container.querySelector(".screen");
      if (!root) throw new Error("no screen panel");
      pointerEvent(root, "pointerdown", "mouse");
      landscape = true;
      media.fire();
      flush();
      expect(card.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      fireEvent.click(ariaButton(card, "Full screen"));
      flush();
      expect(card.container.querySelector(".screen--expanded")).not.toBeNull();
      await waitFor(() => expect(document.activeElement).toBe(button(card, "screen__handle")));
      card.unmount();
    } finally {
      media.restore();
    }
  });

  it("returns a stray focus to the edge handle while the landscape chrome is collapsed", async () => {
    const landscape = true;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      const handle = button(view, "screen__handle");
      await waitFor(() => expect(document.activeElement).toBe(handle));
      const outside = document.createElement("button");
      document.body.append(outside);
      try {
        outside.focus();
        expect(document.activeElement).toBe(handle);
      } finally {
        outside.remove();
      }
      view.unmount();
    } finally {
      media.restore();
    }
  });

  it("keeps the landscape toolbar open while the workbench is showing", () => {
    let landscape = false;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => (
        <ScreenPanel bot="b1" onClose={() => {}} files={{ f1: chatFile("f1", "notes.txt") }} />
      ));
      live();
      fireEvent.click(button(view, "screen__workbench-toggle"));
      flush();
      expect(view.container.querySelector(".screen__workbench")).not.toBeNull();
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__workbench-toggle")).not.toBeNull();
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
      // An idle trackpad cursor never runs an animation frame.
      expect(frames.pending()).toBe(0);

      // A finger moving the cursor into the right edge band starts the follow
      // loop; lifting the finger or leaving the band stops it at once.
      flush(() => inputOptions().onCursor?.({ x: 1279, y: 400 }));
      expect(frames.pending()).toBe(0);
      flush(() => inputOptions().onCursorMotion?.(true));
      expect(frames.pending()).toBeGreaterThan(0);
      const before = stage()?.style.transform ?? "";
      frames.step(16);
      flush();
      const after = stage()?.style.transform ?? "";
      expect(after).not.toBe(before);

      // A centre cursor pushes no edge, so the follow loop stops holding still.
      flush(() => inputOptions().onCursor?.({ x: 640, y: 400 }));
      frames.step(32);
      flush();
      expect(frames.pending()).toBe(0);
      const centred = stage()?.style.transform ?? "";
      frames.step(48);
      flush();
      expect(stage()?.style.transform).toBe(centred);

      // Lifting the finger ends the gesture even while the cursor stays at the
      // edge: the loop never keeps running from its position alone.
      flush(() => inputOptions().onCursor?.({ x: 1279, y: 400 }));
      expect(frames.pending()).toBeGreaterThan(0);
      flush(() => inputOptions().onCursorMotion?.(false));
      expect(frames.pending()).toBe(0);

      // Leaving trackpad stops the loop and clears the cursor.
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

  it("ignores another Computer, keeps a read-only watch's intent, and falls back to the followed activity", () => {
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

    // A read-only Local watch still shows what the Bot is doing on that screen.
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
    expect(locked.container.querySelector(".screen__intent")?.textContent).toBe(
      "Moving the pointer…",
    );
    locked.unmount();
  });

  it("matches a Home Computer action to the shown Bot and keeps other Bots out", () => {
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
    // The backend records Home Computer actions with computer: null. Only the
    // shown Bot's Home action belongs here; another Bot in a Group shares no
    // gesture on this screen.
    flush(() =>
      setActivities([
        screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: null, bot: "b2" }),
      ]),
    );
    expect(view.container.querySelector(".screen__intent")).toBeNull();
    expect(view.container.querySelector(".screen__intent-ring")).toBeNull();

    flush(() =>
      setActivities([
        screenActivity({ kind: "click", point: { x: 100, y: 50 } }, { computer: null, bot: "b1" }),
      ]),
    );
    expect(view.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
    expect(view.container.querySelector(".screen__intent-ring")).not.toBeNull();

    // A read-only Local watch of the same Bot still shows its Home gesture.
    const locked = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        readOnly
        computer={{ id: "p1" } as Computer}
        activity={screenActivity(
          { kind: "click", point: { x: 100, y: 50 } },
          { computer: null, bot: "b1" },
        )}
      />
    ));
    live();
    expect(locked.container.querySelector(".screen__intent")?.textContent).toBe("Clicking…");
    expect(locked.container.querySelector(".screen__intent-ring")).not.toBeNull();
  });

  it("replays the Bot ring animation for consecutive actions with a fresh node", () => {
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
      flush(() =>
        setActivities([
          screenActivity(
            { kind: "click", point: { x: 100, y: 50 } },
            { computer: "p1", action: "a1" },
          ),
        ]),
      );
      const first = view.container.querySelector(".screen__intent-ring");
      expect(first).not.toBeNull();
      flush(() =>
        setActivities([
          screenActivity(
            { kind: "click", point: { x: 100, y: 50 } },
            { computer: "p1", action: "a2" },
          ),
        ]),
      );
      const second = view.container.querySelector(".screen__intent-ring");
      expect(second).not.toBeNull();
      // A new DOM node restarts the CSS animation within the 600ms window.
      expect(second).not.toBe(first);
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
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
    expect(toggle.textContent?.trim()).toBe("");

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
    expect(workbenchLabels(view)).toEqual(["Screen", "Chat files"]);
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
      expect(command).toHaveBeenCalledWith("background_process_list", { computer: "p1" }),
    );
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    await waitFor(() =>
      expect(workbenchLabels(view)).toEqual(["Screen", "Processes", "Chat files"]),
    );
    expect(view.container.querySelector(".screen__workbench")).not.toBeNull();

    fireEvent.click(workbenchTab(view, "Processes"));
    flush();
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Dev server",
    );
    expect(view.container.querySelector(".computer__processes")?.textContent).toContain(
      "Background processes",
    );
    fireEvent.click(workbenchTab(view, "Chat files"));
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
        expect(toggle.textContent?.trim()).toBe("");
        // The icon-only workbench toggle keeps its full accessible name and icon.
        expect(toggle.getAttribute("aria-label")).toBe("Processes and files");
        expect(toggle.querySelector(".icon")).not.toBeNull();
        expect(
          view.container.querySelector(".screen__head .screen__workbench-toggle"),
        ).not.toBeNull();
        fireEvent.click(toggle);
        flush();
        expect(
          view.container.querySelector(".screen__viewport > .screen__workbench"),
        ).not.toBeNull();
        expect(workbenchLabels(view)).toEqual(["Screen", "Chat files"]);
        expect(view.container.querySelector(".screen__workbench-body")).not.toBeNull();
        view.unmount();
      }
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: previous });
    }
  });
});

// The hidden field keeps the browser focus while the reader holds the screen;
// the canvas is only a picture and never takes focus away from typing.
describe("the screen's focus and canvas lifecycle", () => {
  it("keeps native presses on the controlled canvas from stealing typing focus", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const canvas = view.container.querySelector("canvas");
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!canvas || !bridge) throw new Error("the panel is missing its picture or bridge");

    // Watching keeps the canvas in the Tab order for arrow-key panning.
    expect(canvas.tabIndex).toBe(0);

    flush(() => current().callbacks.onControl(true));
    expect(canvas.tabIndex).toBe(-1);
    expect(document.activeElement).toBe(bridge);

    // noVNC's focusOnClick is off; even a native press directly on the canvas
    // leaves focus on the hidden typing field.
    canvas.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
    canvas.dispatchEvent(new Event("touchstart", { bubbles: true, cancelable: true }));
    flush();
    expect(document.activeElement).toBe(bridge);

    // Typing still travels to the remote desktop after that press.
    current().screen.send.mockClear();
    fireEvent.keyDown(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });

    // Giving the screen back makes the watched canvas a Tab stop again.
    flush(() => current().callbacks.onControl(false));
    expect(canvas.tabIndex).toBe(0);
  });

  it("reattaches input to a replacement canvas after a reconnect without dropping the bridge", () => {
    const observers: { callback: ResizeObserverCallback; targets: Element[] }[] = [];
    class FakeResizeObserver {
      private entry: { callback: ResizeObserverCallback; targets: Element[] };
      constructor(callback: ResizeObserverCallback) {
        this.entry = { callback, targets: [] };
        observers.push(this.entry);
      }
      observe(target: Element) {
        this.entry.targets.push(target);
      }
      unobserve() {}
      disconnect() {
        this.entry.targets = [];
      }
    }
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
      flush(() => current().callbacks.onControl(true));
      const host = view.container.querySelector(".screen__view");
      const oldCanvas = host?.querySelector("canvas");
      const bridge = view.container.querySelector(".screen__ime-bridge");
      if (!host || !oldCanvas || !bridge) throw new Error("the panel is missing its canvas");
      const oldOptions = inputOptions();
      const canvasObserver = () =>
        observers.find((entry) =>
          entry.targets.includes(view.container.querySelector("canvas") as Element),
        );

      // A weak-network reconnect replaces the frame buffer's canvas inside the
      // same host; the old one is removed and a new one appended.
      oldCanvas.remove();
      const replacement = document.createElement("canvas");
      replacement.width = 1280;
      replacement.height = 800;
      replacement.style.outline = "none";
      host.appendChild(replacement);
      current().callbacks.onViewerReady?.();
      flush();

      // The replacement's inline noVNC outline is cleared by the reattach too.
      expect(replacement.style.outline).toBe("");

      expect(inputOptions()).not.toBe(oldOptions);
      // Attaching the replacement immediately flushes the input adapter so its
      // frame coordinate bounds are current before the first pointer arrives.
      expect(opened.inputs.at(-1)?.flush).toHaveBeenCalled();
      // The hidden text bridge keeps its node and focus across the reconnect.
      expect(view.container.querySelector(".screen__ime-bridge")).toBe(bridge);
      expect(document.activeElement).toBe(bridge);
      expect(replacement.tabIndex).toBe(-1);
      expect(canvasObserver()?.targets).toContain(replacement);

      Object.defineProperty(replacement, "getBoundingClientRect", {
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

      // A mouse click reaches the desktop through the new canvas.
      current().screen.send.mockClear();
      const down = new Event("pointerdown", { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "mouse",
        pointerId: 1,
        clientX: 640,
        clientY: 400,
        button: 0,
      })) {
        Object.defineProperty(down, name, { value });
      }
      replacement.dispatchEvent(down);
      flush();
      expect(current().screen.send).toHaveBeenCalledWith({ kind: "pointer", x: 640, y: 400 });
      expect(current().screen.send).toHaveBeenCalledWith({
        kind: "button",
        button: 1,
        pressed: true,
      });
      const up = new Event("pointerup", { bubbles: true, cancelable: true });
      for (const [name, value] of Object.entries({
        pointerType: "mouse",
        pointerId: 1,
        clientX: 640,
        clientY: 400,
        button: 0,
      })) {
        Object.defineProperty(up, name, { value });
      }
      replacement.dispatchEvent(up);
      flush();
      expect(current().screen.send).toHaveBeenCalledWith({
        kind: "button",
        button: 1,
        pressed: false,
      });

      // The wheel reaches the desktop and a modifier wheel still zooms locally.
      sizeViewport(view, 390, 640);
      const viewport = view.container.querySelector<HTMLElement>(".screen__viewport");
      observers
        .find((candidate) => candidate.targets.includes(viewport as Element))
        ?.callback([], {} as ResizeObserver);
      flush();
      Object.defineProperty(viewport, "getBoundingClientRect", {
        configurable: true,
        value: () => ({
          left: 0,
          top: 0,
          width: 390,
          height: 640,
          right: 390,
          bottom: 640,
          x: 0,
          y: 0,
          toJSON: () => ({}),
        }),
      });
      current().screen.send.mockClear();
      replacement.dispatchEvent(
        new WheelEvent("wheel", {
          bubbles: true,
          cancelable: true,
          deltaY: 40,
          clientX: 640,
          clientY: 400,
        }),
      );
      flush();
      expect(current().screen.send.mock.calls.some(([event]) => event.kind === "wheel")).toBe(true);
      const stage = view.container.querySelector<HTMLElement>(".screen__stage");
      const beforeZoom = stage?.style.transform ?? "";
      replacement.dispatchEvent(
        new WheelEvent("wheel", {
          bubbles: true,
          cancelable: true,
          deltaY: -120,
          clientX: 640,
          clientY: 400,
          ctrlKey: true,
        }),
      );
      flush();
      expect(stage?.style.transform).not.toBe(beforeZoom);

      // A size change on the replacement canvas updates the picture.
      replacement.width = 1920;
      replacement.height = 1080;
      const entry = observers.find((candidate) => candidate.targets.includes(replacement));
      entry?.callback([], {} as ResizeObserver);
      flush();
      expect(view.container.querySelector<HTMLElement>(".screen__view")?.style.width).toBe(
        "1920px",
      );
      expect(
        view.container.querySelector<HTMLElement>(".screen__viewport")?.style.aspectRatio,
      ).toBe("1920 / 1080");

      // A second replacement announced only through the live state also
      // rebinds the input adapter and keeps the same text bridge.
      const third = document.createElement("canvas");
      third.width = 1280;
      third.height = 800;
      replacement.remove();
      host.appendChild(third);
      current().callbacks.onState("live", null);
      flush();
      expect(canvasObserver()?.targets).toContain(third);
      expect(opened.inputs.at(-1)?.flush).toHaveBeenCalled();
      expect(view.container.querySelector(".screen__ime-bridge")).toBe(bridge);
      expect(third.tabIndex).toBe(-1);
      view.unmount();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

// The picker holds the reader's view and typing focus while a soft keyboard is
// up, filters long login lists, and follows the parent's authoritative list.
describe("the screen's Vault picker lifecycle", () => {
  it("freezes the zoomed view and returns typing focus after a picked click", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    sizeViewport(view, 390, 640);
    flush();
    // Zoom while watching, then take the screen on a phone.
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    const fitted = view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform;
    touchControlled(view);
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
    pointerEvent(canvas, "pointerdown", "touch", 640, 400);
    pointerEvent(canvas, "pointerup", "touch", 640, 400);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    sizeViewport(view, 390, 300);
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const revealed = stage();
    expect(revealed).not.toBe(fitted);

    // Opening the picker blurs the bridge in the browser; the keyboard state
    // and the revealed view stay frozen while the picker is open.
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    expect(stage()).toBe(revealed);

    // Picking a field restores typing focus and keeps the keyboard row open.
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    expect(document.activeElement).toBe(bridge);
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");

    // Hiding the keyboard puts the pre-keyboard fit back.
    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    sizeViewport(view, 390, 640);
    flush();
    expect(stage()).toBe(fitted);
  });

  it("does not return typing focus on a phone when the picker is dismissed by an outside press", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    sizeViewport(view, 390, 640);
    touchControlled(view);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();

    const outside = new Event("pointerdown", { bubbles: true, cancelable: true });
    document.body.dispatchEvent(outside);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    const bridge = view.container.querySelector(".screen__ime-bridge");
    expect(document.activeElement).not.toBe(bridge);
    expect(view.container.querySelector(".screen__keys")).toBeNull();
  });

  it("keeps the desktop keyboard state closed after any Vault dismissal", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    const root = view.container.querySelector(".screen");
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!root || !bridge) throw new Error("the panel is missing its root or bridge");
    const showsKeysWhenTouch = () => {
      pointerEvent(root, "pointerdown", "touch");
      flush();
      const shown = view.container.querySelector(".screen__keys") !== null;
      pointerEvent(root, "pointerdown", "mouse");
      flush();
      return shown;
    };
    const openVault = () => {
      fireEvent.click(button(view, "screen__vault-btn"));
      flush();
      expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    };

    // Escape.
    openVault();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(showsKeysWhenTouch()).toBe(false);

    // An outside press.
    openVault();
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(showsKeysWhenTouch()).toBe(false);

    // Picking a field.
    openVault();
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");
    expect(document.activeElement).toBe(bridge);
    expect(showsKeysWhenTouch()).toBe(false);
  });

  it("keeps the phone keyboard closed when the Vault opened without it", async () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    const footerVault = () => button(view, "screen__vault-btn");
    const keyboardShown = () => view.container.querySelector(".screen__keys") !== null;
    const expectClosedWithStableFocus = async () => {
      expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
      expect(keyboardShown()).toBe(false);
      expect(document.activeElement).not.toBe(bridge);
      await waitFor(() => expect(document.activeElement).toBe(footerVault()));
    };

    // Escape.
    fireEvent.click(footerVault());
    flush();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    await expectClosedWithStableFocus();

    // The trigger toggles the picker closed.
    fireEvent.click(footerVault());
    flush();
    fireEvent.click(footerVault());
    flush();
    await expectClosedWithStableFocus();

    // Picking a field and an outside press leave the keyboard closed too.
    fireEvent.click(footerVault());
    flush();
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");
    await expectClosedWithStableFocus();

    fireEvent.click(footerVault());
    flush();
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
    flush();
    await expectClosedWithStableFocus();
  });

  it("closes an open phone key row and avoids document.body when Vault closes", async () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");

    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const keyRowKey = ariaButton(view, "Vault");
    expect(keyRowKey.className).toContain("screen__vault-key");
    fireEvent.click(keyRowKey);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(keyRowKey.isConnected).toBe(false);
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(view, "screen__vault-btn")));
    expect(document.activeElement).not.toBe(keyRowKey);

    // Picking a field with the keyboard open restores typing and the key row.
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    const pickerKey = ariaButton(view, "Vault");
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.vaultFill).toHaveBeenLastCalledWith("corp-login", "username");
    expect(pickerKey.getAttribute("aria-expanded")).toBe("false");
  });

  it("falls back to a surviving room control when the Vault trigger disappears", async () => {
    const [entries, setEntries] = createSignal<VaultEntry[] | undefined>([vaultEntry()]);
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} immersive vaultEntries={entries()} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    touchControlled(view);
    const back = ariaButton(view, "Back to the Chat");

    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    setEntries([]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(back));

    // With the keyboard open, an outside state change closes both the picker
    // and the key row and still lands on the room's own back button.
    setEntries([vaultEntry()]);
    flush();
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    setEntries([]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(back));
    expect(document.activeElement).not.toBe(document.body);
  });

  it("filters long login lists and replaces its own fetch with the parent's list", async () => {
    const entries = Array.from({ length: 7 }, (_, index) =>
      vaultEntry({
        entry: `e${index}`,
        name: `login-${index}`,
        label: `Shared login ${index}`,
        values: {
          url: `https://${index}.example`,
          username: `user${index}`,
          password: `secret-${index}`,
        },
      }),
    );
    const [parent, setParent] = createSignal<VaultEntry[] | undefined>(entries);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={parent()} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    const picker = () => view.baseElement.querySelector(".screen__vault");
    expect(picker()?.textContent).toContain("user0 · 0.example");
    const filter = picker()?.querySelector<HTMLInputElement>(
      ".screen__vault-filter .search-input__field",
    );
    if (!filter) throw new Error("a long login list has no filter");
    fireEvent.input(filter, { target: { value: "user6" } });
    flush();
    expect(picker()?.textContent).toContain("user6 · 6.example");
    expect(picker()?.textContent).not.toContain("user0 · 0.example");
    expect(picker()?.querySelectorAll(".screen__vault-field").length).toBe(3);
    fireEvent.input(filter, { target: { value: "nothing-matches" } });
    flush();
    expect(picker()?.querySelector(".screen__vault-empty")?.textContent).toBe(
      "No saved entry matches.",
    );

    // The parent's loaded list replaces the panel's own entries.
    setParent([
      vaultEntry({
        entry: "parent",
        name: "parent-login",
        label: "Parent login",
        values: { url: "https://parent.example", username: "parent-user", password: "pw" },
      }),
    ]);
    flush();
    fireEvent.input(filter, { target: { value: "" } });
    flush();
    expect(picker()?.textContent).toContain("Parent login");
    expect(picker()?.textContent).not.toContain("Shared login 0");

    // Deleting the last parent entry removes the button and closes the picker
    // instead of resurrecting the panel's earlier fetch.
    setParent([]);
    flush();
    expect(picker()).toBeNull();
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
  });

  it("uses the parent list instead of keeping its own fetched entries", async () => {
    const fetched = vaultEntry({ entry: "fetched", name: "fetched-login", label: "Fetched login" });
    const commands = {
      command: vi.fn(async () => ({ entries: [fetched], requests: [] })),
    } as unknown as Commands;
    const [parent, setParent] = createSignal<VaultEntry[] | undefined>(undefined);
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={parent()} commands={commands} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    await waitFor(() => expect(view.container.querySelector(".screen__vault-btn")).not.toBeNull());
    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).toContain(
      "Fetched login",
    );

    setParent([
      vaultEntry({
        entry: "parent",
        name: "parent-login",
        label: "Parent login",
        values: { url: "https://parent.example", username: "parent-user", password: "pw" },
      }),
    ]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).toContain("Parent login");
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).not.toContain(
      "Fetched login",
    );

    setParent([]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
  });

  it("keeps Tab inside the Vault picker while a phone room holds focus", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} immersive vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    pointerEvent(view.container.querySelector(".screen") as Element, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    const first = ariaButton(view, "Fill Username from Corp login");
    const last = ariaButton(view, "Fill Site from Corp login");
    expect(document.activeElement).toBe(first);
    last.focus();
    fireEvent.keyDown(last, { key: "Tab" });
    flush();
    expect(document.activeElement).toBe(first);
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
  });
});

// The workbench entry names itself, counts running processes, and returns
// focus deliberately when its selected tab empties.
describe("the screen workbench discoverability", () => {
  it("shows its label, the running process count, and the open state", async () => {
    const { commands } = processCommands([processSession()]);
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
      expect(button(view, "screen__workbench-toggle").getAttribute("aria-label")).toBe(
        "Processes and files · 1 running",
      ),
    );
    const toggle = button(view, "screen__workbench-toggle");
    expect(toggle.querySelector(".screen__workbench-count")?.textContent).toBe("1");
    expect(toggle.textContent?.trim()).toBe("1");
    fireEvent.click(toggle);
    flush();
    expect(toggle.getAttribute("aria-label")).toBe("Back to screen");
    expect(toggle.textContent?.trim()).toBe("");
    expect(toggle.querySelector(".screen__workbench-count")).toBeNull();
  });

  it("restores focus to the trigger or canvas when its tab content disappears", async () => {
    const { commands } = processCommands([processSession()]);
    const [files, setFiles] = createSignal<Record<string, FileSummary>>({
      f1: chatFile("f1", "notes.txt"),
    });
    const view = render(() => (
      <ScreenPanel
        bot="b1"
        onClose={() => {}}
        computer={{ id: "p1" } as Computer}
        commands={commands}
        files={files()}
      />
    ));
    live();
    await waitFor(() =>
      expect(button(view, "screen__workbench-toggle").getAttribute("aria-label")).toBe(
        "Processes and files · 1 running",
      ),
    );
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    fireEvent.click(workbenchTab(view, "Chat files"));
    flush();
    setFiles({});
    flush();
    await waitFor(() =>
      expect(document.activeElement).toBe(button(view, "screen__workbench-toggle")),
    );
    expect(view.container.querySelector(".screen__workbench")).toBeNull();
    view.unmount();

    // With no other tab left the trigger itself is gone; focus moves to the
    // watched canvas rather than document.body.
    const [onlyFiles, setOnlyFiles] = createSignal<Record<string, FileSummary>>({
      f1: chatFile("f1", "notes.txt"),
    });
    const second = render(() => <ScreenPanel bot="b1" onClose={() => {}} files={onlyFiles()} />);
    live();
    fireEvent.click(button(second, "screen__workbench-toggle"));
    flush();
    setOnlyFiles({});
    flush();
    await waitFor(() =>
      expect(document.activeElement).toBe(second.container.querySelector("canvas")),
    );
  });

  it("does not steal focus from the Chat composer when an inline workbench empties", async () => {
    const [files, setFiles] = createSignal<Record<string, FileSummary>>({
      f1: chatFile("f1", "notes.txt"),
    });
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} files={files()} />);
    live();
    fireEvent.click(button(view, "screen__workbench-toggle"));
    flush();
    fireEvent.click(workbenchTab(view, "Chat files"));
    flush();
    const composer = document.createElement("textarea");
    document.body.append(composer);
    composer.focus();
    setFiles({});
    flush();
    await waitFor(() => {
      expect(view.container.querySelector(".screen__workbench")).toBeNull();
      expect(document.activeElement).toBe(composer);
    });
    composer.remove();
  });
});

// Layout, focus migration, and landscape chrome on the phone and desktop card.
describe("the screen's expanded and landscape surfaces", () => {
  it("keeps the inline card full width with the real picture ratio", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const viewport = view.container.querySelector<HTMLElement>(".screen__viewport");
    expect(viewport?.style.maxWidth).toBe("");
    expect(viewport?.style.aspectRatio).toBe("1280 / 800");
  });

  it("keeps the read-only label in the phone room", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} readOnly immersive />);
    live();
    const control = view.container.querySelector(".screen__control");
    expect(control?.textContent).toBe("Read-only");
    expect(control?.classList.contains("screen__control--readonly")).toBe(true);
  });

  it("moves focus into the expanded card", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    expect(document.activeElement).toBe(button(view, "screen__close"));
    view.unmount();

    const controlled = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(controlled, "Full screen"));
    flush();
    expect(document.activeElement).toBe(controlled.container.querySelector(".screen__ime-bridge"));
  });

  it("does not reclaim typing focus when the card expands after an escape", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).toBe(bridge);
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);

    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    expect(view.container.querySelector(".screen--expanded")).not.toBeNull();
    expect(document.activeElement).toBe(close);
    expect(document.activeElement).not.toBe(bridge);
  });

  it("uses the surface's own control after a room becomes an expanded card", () => {
    const [immersive, setImmersive] = createSignal(true);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive={immersive()} />);
    live();
    const back = ariaButton(view, "Back to the Chat");
    expect(document.activeElement).toBe(back);
    const outside = document.createElement("button");
    document.body.append(outside);
    try {
      outside.focus();
      expect(document.activeElement).toBe(back);
    } finally {
      outside.remove();
    }

    setImmersive(false);
    flush();
    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);
    const other = document.createElement("button");
    document.body.append(other);
    try {
      other.focus();
      expect(document.activeElement).toBe(close);
    } finally {
      other.remove();
    }
    view.unmount();
  });

  it("never stacks the room and expanded surface modifiers", () => {
    const [immersive, setImmersive] = createSignal(false);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive={immersive()} />);
    live();
    fireEvent.click(ariaButton(view, "Full screen"));
    flush();
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    expect(root.classList.contains("screen--expanded")).toBe(true);
    expect(root.classList.contains("screen--room")).toBe(false);
    setImmersive(true);
    flush();
    expect(root.classList.contains("screen--room")).toBe(true);
    expect(root.classList.contains("screen--expanded")).toBe(false);
    view.unmount();
  });

  it("clears the stage transition after the programmatic change settles", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      sizeViewport(view, 390, 640);
      flush();
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
      const stage = () =>
        view.container.querySelector<HTMLElement>(".screen__stage")?.classList ?? null;
      expect(stage()?.contains("screen__stage--animate")).toBe(true);
      vi.advanceTimersByTime(199);
      flush();
      expect(stage()?.contains("screen__stage--animate")).toBe(true);
      vi.advanceTimersByTime(1);
      flush();
      expect(stage()?.contains("screen__stage--animate")).toBe(false);
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("collapses the landscape chrome on rotation and reopens it for an error", () => {
    let landscape = false;
    const media = stubMatchMedia((query) =>
      query.includes("max-height") ? landscape : query.includes("pointer: coarse"),
    );
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
      live();
      expect(view.container.querySelector(".screen__chrome-toggle")).toBeNull();

      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).not.toBeNull();
      expect(button(view, "screen__handle")).toBeTruthy();

      // An error reopens the chrome and stays visible as its own alert.
      flush(() => current().callbacks.onError("the screen did not start"));
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
        "The screen could not be shown.",
      );

      // Rotating again while the error is showing keeps the chrome open.
      landscape = false;
      media.fire();
      flush();
      landscape = true;
      media.fire();
      flush();
      expect(view.container.querySelector(".screen--chrome-collapsed")).toBeNull();
      view.unmount();
    } finally {
      media.restore();
    }
  });
});

// Direct-touch edge strip, soft-keyboard reveals, and the desktop Keys popover.
describe("the screen's touch edge and soft keyboard", () => {
  function edgeDrag(strip: HTMLElement, type: string, y: number, x = 380) {
    const event = new Event(type, { bubbles: true, cancelable: true });
    for (const [name, value] of Object.entries({
      pointerType: "touch",
      pointerId: 7,
      clientX: x,
      clientY: y,
    })) {
      Object.defineProperty(event, name, { value });
    }
    strip.dispatchEvent(event);
    flush();
  }

  it("forwards a tap on the right-edge strip as a remote left click", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    current().screen.send.mockClear();
    edgeDrag(strip, "pointerdown", 200);
    edgeDrag(strip, "pointerup", 200);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "pointer", x: 380, y: 200 },
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("skips an edge-strip tap that falls outside the picture", () => {
    opened.display = { width: 300, height: 200 };
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    current().screen.send.mockClear();
    // The strip sits at the right edge of the viewport; at this display size
    // a point beside the picture has no display coordinate and sends nothing.
    edgeDrag(strip, "pointerdown", 100, 380);
    edgeDrag(strip, "pointerup", 100, 380);
    expect(current().screen.send).not.toHaveBeenCalled();

    // A tap inside the picture still reaches the remote left click.
    edgeDrag(strip, "pointerdown", 100, 100);
    edgeDrag(strip, "pointerup", 100, 100);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "pointer", x: 100, y: 100 },
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("clears the edge-scroll remainder when the drag reverses", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    touchControlled(view);
    const strip = view.container.querySelector<HTMLElement>(".screen__edge-scroll");
    if (!strip) throw new Error("no edge scroll strip");
    current().screen.send.mockClear();
    edgeDrag(strip, "pointerdown", 200);
    // Up 30px, then down twice by 20px. Without a direction reset the residual
    // +30 would cancel the first 20, leaving no wheel turn at all.
    edgeDrag(strip, "pointermove", 170);
    edgeDrag(strip, "pointermove", 190);
    edgeDrag(strip, "pointermove", 210);
    edgeDrag(strip, "pointerup", 210);
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "wheel", delta: -1 },
    ]);
  });

  it("reveals the focused point in the 40% band and repeats as the frame shrinks", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    flush();
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    touchControlled(view);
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
    pointerEvent(canvas, "pointerdown", "touch", 640, 400);
    pointerEvent(canvas, "pointerup", "touch", 640, 400);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const placement = (transform: string) => {
      const x = Number(transform.match(/translate3d\(([-\d.]+)px/)?.[1] ?? 0);
      const y = Number(transform.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px/)?.[1] ?? 0);
      const scale = Number(transform.match(/scale\(([-\d.]+)\)/)?.[1] ?? 1);
      return { x, y, scale };
    };

    sizeViewport(view, 390, 300);
    flush();
    const first = placement(stage());
    // Display point (640, 400) lands two-fifths down the visible 300px room.
    expect(first.y + 400 * first.scale).toBeCloseTo(300 * 0.4, 0);

    // A further shrink that leaves the point outside the visible band reveals
    // it again at the new 40% line instead of keeping the old position.
    sizeViewport(view, 390, 100);
    flush();
    const second = placement(stage());
    expect(second.y + 400 * second.scale).toBeCloseTo(100 * 0.4, 0);
    expect(second.y).not.toBeCloseTo(first.y, 1);
  });

  it("uses the trackpad cursor as the point the keyboard must keep visible", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    flush();
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    touchControlled(view);
    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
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
    // A finger far from the cursor must not become the focus point.
    pointerEvent(canvas, "pointerdown", "touch", 20, 20);
    pointerEvent(canvas, "pointerup", "touch", 20, 20);
    flush(() => inputOptions().onCursor?.({ x: 640, y: 400 }));
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    sizeViewport(view, 390, 300);
    flush();
    const transform =
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const y = Number(transform.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px/)?.[1] ?? 0);
    const scale = Number(transform.match(/scale\(([-\d.]+)\)/)?.[1] ?? 1);
    expect(y + 400 * scale).toBeCloseTo(300 * 0.4, 0);
  });

  it("blurs the bridge when the visual viewport returns after a keyboard shrink", () => {
    const viewportTarget = new EventTarget() as EventTarget & { height: number };
    viewportTarget.height = 640;
    const previous = Object.getOwnPropertyDescriptor(window, "visualViewport");
    Object.defineProperty(window, "visualViewport", {
      configurable: true,
      value: viewportTarget,
    });
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
      // The room's frame sits between the head and the foot, so it is shorter
      // than the visual viewport by the chrome height; the keyboard baseline
      // must compare like with like.
      sizeViewport(view, 390, 520);
      flush();
      touchControlled(view);
      fireEvent.click(ariaButton(view, "Show keyboard"));
      flush();
      const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
      expect(document.activeElement).toBe(bridge);
      expect(view.container.querySelector(".screen__keys")).not.toBeNull();

      // The keyboard shrinks the visual viewport, then the system closes it
      // without blurring the field.
      viewportTarget.height = 480;
      viewportTarget.dispatchEvent(new Event("resize"));
      sizeViewport(view, 390, 360);
      flush();
      expect(view.container.querySelector(".screen__keys")).not.toBeNull();

      viewportTarget.height = 640;
      sizeViewport(view, 390, 520);
      viewportTarget.dispatchEvent(new Event("resize"));
      flush();
      expect(document.activeElement).not.toBe(bridge);
      expect(view.container.querySelector(".screen__keys")).toBeNull();
      view.unmount();
    } finally {
      if (previous) Object.defineProperty(window, "visualViewport", previous);
      else Reflect.deleteProperty(window, "visualViewport");
    }
  });

  it("keeps desktop Keys working without a text capability and traps Tab", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} immersive />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", false, false)));
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__paste")).toBeNull();
    fireEvent.click(button(view, "screen__keys-btn"));
    flush();
    const popover = view.baseElement.querySelector(".screen__keys-pop");
    expect(popover).not.toBeNull();
    expect(popover?.textContent).toContain("Esc");
    expect(popover?.textContent).toContain("Tab");
    expect(popover?.textContent).not.toContain("Paste to screen");
    const buttons = [...(popover?.querySelectorAll<HTMLButtonElement>("button") ?? [])];
    const first = buttons[0];
    const last = buttons[buttons.length - 1];
    if (!first || !last) throw new Error("the Keys popover has no buttons");
    expect(document.activeElement).toBe(first);
    last.focus();
    fireEvent.keyDown(last, { key: "Tab" });
    flush();
    expect(document.activeElement).toBe(first);

    // An outside press closes it and swallows the completion click.
    const reachedBody = vi.fn();
    document.body.addEventListener("click", reachedBody);
    try {
      document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      expect(view.baseElement.querySelector(".screen__keys-pop")).toBeNull();
      document.body.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(reachedBody).not.toHaveBeenCalled();
    } finally {
      document.body.removeEventListener("click", reachedBody);
    }
  });

  it("starts the trackpad cursor at the visible viewport centre and draws its hotspot at the tip", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    flush();
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    const transform =
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const x = Number(transform.match(/translate3d\(([-\d.]+)px/)?.[1] ?? 0);
    const y = Number(transform.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px/)?.[1] ?? 0);
    const scale = Number(transform.match(/scale\(([-\d.]+)\)/)?.[1] ?? 1);
    const start = inputOptions().cursorStart?.();
    expect(start).not.toBeNull();
    expect(start?.x).toBeCloseTo((195 - x) / scale, 0);
    expect(start?.y).toBeCloseTo((320 - y) / scale, 0);

    touchControlled(view);
    fireEvent.click(ariaButton(view, "Trackpad"));
    flush();
    flush(() => inputOptions().onCursor?.({ x: 100, y: 50 }));
    const cursor = view.container.querySelector<SVGElement>(".screen__cursor");
    expect(cursor?.style.transform).toContain("translate(-5.3px, -3.5px)");
  });
});

describe("the screen's remaining f1 regressions", () => {
  it("names the takeover notice by input mode and keeps the Chinese wording", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
      "You have the screen",
    );
    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
      "正在控制屏幕",
    );
    fireEvent.click(ariaButton(view, "开始输入"));
    flush();
    expect(ariaButton(view, "右方向键")).toBeTruthy();
    expect(ariaButton(view, "Ctrl")).toBeTruthy();
    view.unmount();
  });

  it("leaves the rings alone when a clamped pan cannot move the picture", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      touchControlled(view);
      sizeViewport(view, 390, 640);
      flush();
      flush(() => inputOptions().onRipple?.({ kind: "left", x: 100, y: 50 }));
      expect(view.container.querySelector(".screen__ripple")).not.toBeNull();
      // Fitted: there is nowhere to pan, so the transform stays the same and
      // the transient ring must not be cleared as if the view had moved.
      flush(() => inputOptions().view?.panBy(20, 20));
      flush();
      expect(view.container.querySelector(".screen__ripple")).not.toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });

  it("passes zoom shortcuts to the picture view and restores Keys focus after outside press", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    sizeViewport(view, 390, 640);
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const before = stage();
    flush(() => inputOptions().view?.zoomStep?.(1));
    expect(stage()).not.toBe(before);
    const zoomed = stage();
    flush(() => inputOptions().view?.toggleFitHundred?.());
    expect(stage()).not.toBe(zoomed);

    fireEvent.click(button(view, "screen__keys-btn"));
    flush();
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
    flush();
    expect(view.baseElement.querySelector(".screen__keys-pop")).toBeNull();
    expect(document.activeElement).toBe(view.container.querySelector(".screen__ime-bridge"));
  });
});

describe("the screen's completion-click swallow", () => {
  it("swallows a delayed click after an outside press and leaves later presses alone", async () => {
    vi.useFakeTimers();
    try {
      const view = render(() => (
        <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
      ));
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
      flush(() => current().callbacks.onControl(true));
      const vaultButton = button(view, "screen__vault-btn");
      const under = document.createElement("button");
      under.type = "button";
      const acted = vi.fn();
      under.addEventListener("click", acted);
      document.body.append(under);

      // A real press elsewhere dismisses the picker on pointerdown; the browser
      // delivers its click only after pointerup, often a long task later.
      fireEvent.click(vaultButton);
      flush();
      expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
      under.dispatchEvent(new Event("pointerup", { bubbles: true, cancelable: true }));
      await vi.advanceTimersByTimeAsync(150);
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).not.toHaveBeenCalled();

      // The next genuine press and its click are never swallowed.
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(1);

      // A fresh pointerdown disarms the swallow even when the completion click
      // never arrives before the next press.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(2);

      // A keydown after the dismissing press also disarms the swallow, so a
      // click delivered by keyboard activation is never dropped.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      document.body.dispatchEvent(
        new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }),
      );
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(3);

      // A bounded fallback releases an arm that receives no click at all.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      await vi.advanceTimersByTimeAsync(1000);
      under.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
      expect(acted).toHaveBeenCalledTimes(4);

      // Unmounting while armed removes the listener and its fallback timer.
      fireEvent.click(vaultButton);
      flush();
      under.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
      flush();
      view.unmount();
      flush();
      // The shared Popover may still hold its one placement frame; the
      // swallow fallback is gone with the panel once that frame drains.
      await vi.advanceTimersByTimeAsync(20);
      expect(vi.getTimerCount()).toBe(0);
      under.remove();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("the watched canvas's keyboard focus ring", () => {
  it("clears noVNC's inline outline so keyboard focus is visible only while watched", () => {
    opened.inlineOutline = "none";
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    // Attaching removed the inline style that outranked the stylesheet ring.
    expect(canvas.style.outline).toBe("");
    expect(canvas.tabIndex).toBe(0);

    // A later inline write is cleared again when the tab stop changes; the
    // controlled canvas is out of the Tab order and the watched one returns.
    canvas.style.outline = "none";
    flush(() => current().callbacks.onControl(true));
    expect(canvas.tabIndex).toBe(-1);
    expect(canvas.style.outline).toBe("");
    flush(() => current().callbacks.onControl(false));
    expect(canvas.tabIndex).toBe(0);
    expect(canvas.style.outline).toBe("");
    view.unmount();
  });
});
