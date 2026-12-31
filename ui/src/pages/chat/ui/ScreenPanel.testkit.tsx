// Shared harness and fixtures for ScreenPanel unit tests.
import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, vi } from "vitest";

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
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import type { ControlEvent, InputOptions } from "../model/input";
import type { ScreenCallbacks, ScreenCapabilities, ScreenOptions } from "../model/screen";
import ScreenPanel from "./ScreenPanel";

export const opened = {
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
};

export function mockOpenScreen(
  target: HTMLElement,
  _bot: string,
  callbacks: ScreenCallbacks,
  options: ScreenOptions,
) {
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
}

export function createMockAttachInput(
  realAttachInput: (
    canvas: HTMLCanvasElement,
    send: (event: ControlEvent) => void,
    options: InputOptions,
  ) => { flush: () => void; detach: () => void },
) {
  return (
    canvas: HTMLCanvasElement,
    send: (event: ControlEvent) => void,
    options: InputOptions,
  ) => {
    opened.inputOptions.push(options);
    const adapter = realAttachInput(canvas, send, options);
    const flushAdapter = vi.fn(() => adapter.flush());
    opened.inputs.push({ flush: flushAdapter });
    return { ...adapter, flush: flushAdapter };
  };
}

export function current() {
  const screen = opened.screens.at(-1);
  const callbacks = opened.callbacks.at(-1);
  if (!screen || !callbacks) throw new Error("the panel did not open a screen");
  return { screen, callbacks, options: opened.options.at(-1) ?? {} };
}

export function inputOptions(): InputOptions {
  const options = opened.inputOptions.at(-1);
  if (!options) throw new Error("the panel did not attach input");
  return options;
}

// One saved login entry as vault_list answers it. The secret values are real
// strings so a test can prove the picker never renders them.
export function vaultEntry(overrides: Partial<VaultEntry> = {}): VaultEntry {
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

export function chatFile(id: string, name: string, size = 1024): FileSummary {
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

export function screenActivity(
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

export function processSession(overrides: Record<string, unknown> = {}) {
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

export function processCommands(sessions: ReturnType<typeof processSession>[] = []) {
  const command = vi.fn(async (name: string) => {
    if (name === "background_process_list") return { sessions };
    throw new Error(`unexpected command ${name}`);
  });
  return { commands: { command } as unknown as Commands, command };
}

export function hostedComputer(overrides: Partial<Computer> = {}): Computer {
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

export const hostedCapability: ComputerCapability = {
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

export function restartCommands(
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

export function restartPanel(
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

export function live() {
  const { callbacks } = current();
  flush(() => callbacks.onState("live", null));
}

export function ariaButton(view: ReturnType<typeof render>, label: string): HTMLButtonElement {
  const found =
    view.container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`) ??
    view.baseElement.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
  if (!found) throw new Error(`no ${label} button in the panel`);
  return found;
}

export function button(view: ReturnType<typeof render>, className: string): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(`.${className}`);
  if (!found) throw new Error(`no ${className} in the panel`);
  return found;
}

export function workbenchTab(view: ReturnType<typeof render>, label: string): HTMLButtonElement {
  const tabs = [
    ...view.container.querySelectorAll<HTMLButtonElement>(
      ".screen__workbench-tabs .segmented__item",
    ),
  ];
  const found = tabs.find((tab) => tab.textContent?.trim() === label);
  if (!found) throw new Error(`no ${label} workbench tab in the panel`);
  return found;
}

export function workbenchLabels(view: ReturnType<typeof render>): string[] {
  return [
    ...view.container.querySelectorAll<HTMLButtonElement>(
      ".screen__workbench-tabs .segmented__item",
    ),
  ].map((tab) => tab.textContent?.trim() ?? "");
}

export function ringPosition(view: ReturnType<typeof render>): number[] {
  const spot = view.container.querySelector<HTMLElement>(".screen__intent-spot");
  return [...(spot?.style.transform ?? "").matchAll(/(-?[\d.]+)px/g)].map((match) =>
    Number(match[1]),
  );
}

export function control(view: ReturnType<typeof render>): HTMLButtonElement {
  const found = view.container.querySelector<HTMLButtonElement>(".screen__action");
  if (!found) throw new Error("no control button in the panel");
  return found;
}

export function note(view: ReturnType<typeof render>): string {
  return view.container.querySelector(".screen__note")?.textContent ?? "";
}

export function pointerEvent(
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

export function capabilities(
  os: ScreenCapabilities["os"],
  text = true,
  vaultFill = false,
): ScreenCapabilities {
  return { text, wheel_x: false, vault_fill: vaultFill, os };
}

let restoreClipboard: (() => void) | null = null;

export function stubClipboard(readText: () => Promise<string>) {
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

export function sizeViewport(view: ReturnType<typeof render>, width: number, height: number) {
  const viewport = view.container.querySelector<HTMLElement>(".screen__viewport");
  if (!viewport) throw new Error("no screen viewport in the panel");
  Object.defineProperty(viewport, "clientWidth", { configurable: true, value: width });
  Object.defineProperty(viewport, "clientHeight", { configurable: true, value: height });
  window.dispatchEvent(new Event("resize"));
  flush();
}

export function touchControlled(view: ReturnType<typeof render>) {
  const root = view.container.querySelector(".screen");
  if (!root) throw new Error("no screen panel");
  pointerEvent(root, "pointerdown", "touch");
  flush(() => current().callbacks.onControl(true));
}

export function stubMatchMedia(matchesFor: (query: string) => boolean) {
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

export function stubFrames() {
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

export function useScreenPanelHooks() {
  beforeEach(() => {
    opened.screens.length = 0;
    opened.callbacks.length = 0;
    opened.options.length = 0;
    opened.inputOptions.length = 0;
    opened.inputs.length = 0;
    opened.display = { width: 1280, height: 800 };
    opened.inlineOutline = null;
    const originalWarn = console.warn.bind(console);
    vi.spyOn(console, "warn").mockImplementation((...args: unknown[]) => {
      if (args[0] === "[neha:screen]") return;
      originalWarn(...args);
    });
  });

  afterEach(() => {
    cleanup();
    forgetShortcutLayers();
    restoreClipboard?.();
    restoreClipboard = null;
    flush(() => setLocale("en-US"));
    vi.restoreAllMocks();
  });
}
