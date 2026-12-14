// The panel's controls: watching, taking the screen, giving it back, and the
// Space's word about who holds it. The frame buffer client is stood in, so the
// panel is checked without a picture or a browser.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { ScreenCallbacks, ScreenCapabilities, ScreenOptions } from "../model/screen";
import ScreenPanel from "./ScreenPanel";

const opened = vi.hoisted(() => ({
  screens: [] as {
    claim: ReturnType<typeof vi.fn>;
    release: ReturnType<typeof vi.fn>;
    send: ReturnType<typeof vi.fn>;
    close: ReturnType<typeof vi.fn>;
  }[],
  callbacks: [] as ScreenCallbacks[],
  options: [] as ScreenOptions[],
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
      canvas.width = 1280;
      canvas.height = 800;
      target.appendChild(canvas);
      const screen = {
        claim: vi.fn(),
        release: vi.fn(),
        send: vi.fn(),
        close: vi.fn(),
      };
      opened.screens.push(screen);
      opened.callbacks.push(callbacks);
      opened.options.push(options);
      return screen;
    },
  };
});

function current() {
  const screen = opened.screens.at(-1);
  const callbacks = opened.callbacks.at(-1);
  if (!screen || !callbacks) throw new Error("the panel did not open a screen");
  return { screen, callbacks, options: opened.options.at(-1) ?? {} };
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

function capabilities(os: ScreenCapabilities["os"], text = true): ScreenCapabilities {
  return { text, wheel_x: false, vault_fill: false, os };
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
});

afterEach(() => {
  cleanup();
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
    expect(view.container.textContent).toContain("the Bot is paused");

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
    const y = Number(after.match(/translate\([-\d.]+px,\s*([-\d.]+)px\)/)?.[1]);
    expect(y).toBeLessThan(-400);

    // Hiding the keyboard puts the view the keyboard interrupted back.
    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    sizeViewport(view, 390, 640);
    flush();
    expect(stage().style.transform).toBe(before);
  });
});
