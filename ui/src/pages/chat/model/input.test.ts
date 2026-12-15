import { afterEach, describe, expect, it, vi } from "vitest";

import {
  attachInput,
  type ControlEvent,
  type InputOptions,
  KEYSYMS,
  keysymFor,
  type ScreenView,
  type TouchMode,
} from "./input";
import { DOUBLE_TAP_MS, LONG_PRESS_ARM_MS, LONG_PRESS_MS } from "./trackpad";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

// A canvas the tests can point at without a frame buffer: it is 1280×800 in
// its own pixels and rendered at 640×400 on the page, so the two sizes differ.
function makeCanvas(): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = 1280;
  canvas.height = 800;
  canvas.getBoundingClientRect = () =>
    ({
      x: 10,
      y: 20,
      left: 10,
      top: 20,
      width: 640,
      height: 400,
      right: 650,
      bottom: 420,
      toJSON: () => ({}),
    }) as DOMRect;
  document.body.appendChild(canvas);
  return canvas;
}

function attach(
  controlled: () => boolean = () => true,
  view?: ScreenView,
  extra: Partial<InputOptions> = {},
) {
  const canvas = makeCanvas();
  const events: ControlEvent[] = [];
  const attachment = attachInput(canvas, (event) => events.push(event), {
    controlled,
    displaySize: () => ({ width: canvas.width, height: canvas.height }),
    view,
    ...extra,
  });
  return {
    canvas,
    events,
    attachment,
    detach: attachment.detach,
    flush: attachment.flush,
  };
}

// One key event, naming the browser's own `code` so two events of one physical
// key are the same key however the modifiers change the letter.
function pressKey(canvas: HTMLCanvasElement, type: "keydown" | "keyup", key: string, code: string) {
  const event = new KeyboardEvent(type, { key, code, cancelable: true });
  canvas.dispatchEvent(event);
  return event;
}

// A pointer event. jsdom has no PointerEvent, so a mouse event stands in with
// the pointer identity the adapter reads.
function pointer(
  canvas: HTMLCanvasElement,
  type: string,
  init: MouseEventInit & { pointerId?: number; timeStamp?: number },
) {
  const event = new MouseEvent(type, init);
  Object.defineProperty(event, "pointerId", { value: init.pointerId ?? 1 });
  if (init.timeStamp !== undefined) {
    Object.defineProperty(event, "timeStamp", { value: init.timeStamp });
  }
  canvas.dispatchEvent(event);
  return event;
}

// One finger. jsdom has no PointerEvent, so a mouse event stands in with the
// pointer identity and the touch type the adapter reads.
function touch(
  canvas: HTMLCanvasElement,
  type: string,
  pointerId: number,
  clientX: number,
  clientY: number,
  timeStamp?: number,
  pointerType: "touch" | "pen" = "touch",
) {
  const event = new MouseEvent(type, { clientX, clientY, cancelable: true });
  Object.defineProperty(event, "pointerId", { value: pointerId });
  Object.defineProperty(event, "pointerType", { value: pointerType });
  if (timeStamp !== undefined) {
    Object.defineProperty(event, "timeStamp", { value: timeStamp });
  }
  canvas.dispatchEvent(event);
  return event;
}

// A manual animation-frame queue so a test decides exactly when coalesced
// cursor or pointer movement is sent.
function manualFrames() {
  const frames: FrameRequestCallback[] = [];
  const request = vi.fn((callback: FrameRequestCallback) => {
    frames.push(callback);
    return frames.length;
  });
  const cancel = vi.fn();
  vi.stubGlobal("requestAnimationFrame", request);
  vi.stubGlobal("cancelAnimationFrame", cancel);
  return {
    request,
    cancel,
    flush: (timeStamp = 0) => {
      const next = frames.shift();
      if (next) next(timeStamp);
    },
  };
}

// The wheel is measured against the same display as the pointer.
function wheel(canvas: HTMLCanvasElement, init: WheelEventInit) {
  const event = new WheelEvent("wheel", {
    clientX: 330,
    clientY: 220,
    cancelable: true,
    ...init,
  });
  canvas.dispatchEvent(event);
  return event;
}

describe("one screen's pointer and wheel", () => {
  it("maps the canvas to the display, clamps to its bounds, and flushes moves", () => {
    const { canvas, events, flush } = attach();
    // Halfway across the rendered canvas is halfway across the display.
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    flush();
    expect(events.at(-1)).toEqual({ kind: "pointer", x: 640, y: 400 });
    // A point past the edge lands on the last pixel of the display.
    pointer(canvas, "pointermove", { clientX: 650, clientY: 420 });
    flush();
    expect(events.at(-1)).toEqual({ kind: "pointer", x: 1279, y: 799 });
    // A click carries the point it was made at and a button the desktop knows.
    pointer(canvas, "pointerdown", { clientX: 10, clientY: 20, button: 2 });
    expect(events.slice(-2)).toEqual([
      { kind: "pointer", x: 0, y: 0 },
      { kind: "button", button: 3, pressed: true },
    ]);
    pointer(canvas, "pointerup", { clientX: 10, clientY: 20, button: 2 });
    expect(events.at(-1)).toEqual({ kind: "button", button: 3, pressed: false });
    // The wheel turns in notches: a hundred pixels are two of them.
    wheel(canvas, { deltaY: 100 });
    expect(events.at(-1)).toEqual({ kind: "wheel", delta: 2 });
    wheel(canvas, { deltaY: -50 });
    expect(events.at(-1)).toEqual({ kind: "wheel", delta: -1 });
  });

  it("coalesces controlled mouse moves into one position per frame and flushes before a click", () => {
    const frames: FrameRequestCallback[] = [];
    const request = vi.fn((callback: FrameRequestCallback) => {
      frames.push(callback);
      return frames.length;
    });
    const cancel = vi.fn();
    vi.stubGlobal("requestAnimationFrame", request);
    vi.stubGlobal("cancelAnimationFrame", cancel);
    const { canvas, events, flush } = attach();
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    pointer(canvas, "pointermove", { clientX: 400, clientY: 300 });
    expect(request).toHaveBeenCalledTimes(1);
    expect(events).toEqual([]);
    // The frame sends only the newest position.
    frames.shift()?.(0);
    expect(events).toEqual([{ kind: "pointer", x: 780, y: 560 }]);
    events.length = 0;

    // A fresh move waits for the next frame, and a click flushes it first.
    pointer(canvas, "pointermove", { clientX: 500, clientY: 260 });
    pointer(canvas, "pointerdown", { clientX: 10, clientY: 20, button: 0 });
    expect(cancel).toHaveBeenCalled();
    expect(events).toEqual([
      { kind: "pointer", x: 980, y: 480 },
      { kind: "pointer", x: 0, y: 0 },
      { kind: "button", button: 1, pressed: true },
    ]);
    events.length = 0;

    // A wheel also flushes the waiting position, and flush() sends it by hand.
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    wheel(canvas, { deltaY: 40 });
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "pointer", x: 640, y: 400 },
      { kind: "wheel", delta: 1 },
    ]);
    events.length = 0;
    pointer(canvas, "pointermove", { clientX: 400, clientY: 300 });
    flush();
    expect(events).toEqual([{ kind: "pointer", x: 780, y: 560 }]);
  });

  it("sends controlled mouse moves synchronously without an animation frame", () => {
    vi.stubGlobal("requestAnimationFrame", undefined);
    const { canvas, events } = attach();
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    expect(events).toEqual([{ kind: "pointer", x: 640, y: 400 }]);
  });

  it("sends horizontal wheel turns only when supported and keeps both axes", () => {
    const supported = attach(() => true, undefined, { wheelX: () => true });
    // A horizontal turn is a zero vertical delta with a horizontal step.
    wheel(supported.canvas, { deltaX: 100 });
    expect(supported.events.at(-1)).toEqual({ kind: "wheel", delta: 0, dx: 2 });
    // Vertical residual is dropped when the direction turns around.
    wheel(supported.canvas, { deltaY: 30 });
    wheel(supported.canvas, { deltaY: -50 });
    expect(supported.events.at(-1)).toEqual({ kind: "wheel", delta: -1 });
    // The horizontal axis keeps its own residual and reverses on its own.
    wheel(supported.canvas, { deltaX: 30 });
    wheel(supported.canvas, { deltaX: -50 });
    expect(supported.events.at(-1)).toEqual({ kind: "wheel", delta: 0, dx: -1 });

    // A Space that does not know horizontal scrolling gets no dx field.
    const vertical = attach();
    wheel(vertical.canvas, { deltaX: 100 });
    expect(vertical.events.some((event) => event.kind === "wheel")).toBe(false);
    wheel(vertical.canvas, { deltaX: 100, deltaY: 40 });
    expect(vertical.events.at(-1)).toEqual({ kind: "wheel", delta: 1 });
  });

  it("gives a controlled desktop its context menu, focuses the input, and leaves touch taps alone", () => {
    const focusInput = vi.fn();
    const { canvas } = attach(() => true, undefined, { focusInput });
    const menu = new MouseEvent("contextmenu", { cancelable: true });
    canvas.dispatchEvent(menu);
    expect(menu.defaultPrevented).toBe(true);

    // A mouse press moves typing focus to the hidden field.
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0 });
    expect(focusInput).toHaveBeenCalledTimes(1);
    pointer(canvas, "pointerup", { clientX: 330, clientY: 220, button: 0 });
    // A finger tap must not open a phone keyboard by itself.
    touch(canvas, "pointerdown", 1, 330, 220);
    touch(canvas, "pointerup", 1, 330, 220);
    expect(focusInput).toHaveBeenCalledTimes(1);

    // A watched picture keeps the browser's menu.
    const watched = attach(() => false);
    const watchedMenu = new MouseEvent("contextmenu", { cancelable: true });
    watched.canvas.dispatchEvent(watchedMenu);
    expect(watchedMenu.defaultPrevented).toBe(false);
  });

  it("sends nothing while the viewer does not hold the screen", () => {
    const { canvas, events } = attach(() => false);
    const key = pressKey(canvas, "keydown", "a", "KeyA");
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0 });
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    const scroll = wheel(canvas, { deltaY: 100 });
    expect(events).toEqual([]);
    // The page keeps its own shortcuts while it does not hold the screen.
    expect(key.defaultPrevented).toBe(false);
    expect(scroll.defaultPrevented).toBe(false);
  });

  it("releases a held button when the canvas loses focus", () => {
    const { canvas, events } = attach();
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0 });
    events.length = 0;
    canvas.dispatchEvent(new FocusEvent("blur"));
    expect(events).toEqual([{ kind: "button", button: 1, pressed: false }]);
  });

  it("releases a canceled pointer's buttons", () => {
    const { canvas, events } = attach();
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0, pointerId: 7 });
    events.length = 0;
    pointer(canvas, "pointercancel", { clientX: 330, clientY: 220, pointerId: 7 });
    expect(events).toEqual([{ kind: "button", button: 1, pressed: false }]);
    // A browser that still sends the pointer's up releases a button that is
    // already up; the desktop ignores a release it did not owe.
    pointer(canvas, "pointerup", { clientX: 330, clientY: 220, button: 0, pointerId: 7 });
    expect(events.slice(1)).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("releases a held button when the page hides", () => {
    const { canvas, events } = attach();
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0 });
    events.length = 0;
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      value: "hidden",
    });
    try {
      document.dispatchEvent(new Event("visibilitychange"));
    } finally {
      Reflect.deleteProperty(document, "visibilityState");
    }
    expect(events).toEqual([{ kind: "button", button: 1, pressed: false }]);
  });

  it("releases what it holds before it detaches", () => {
    const { canvas, events, detach } = attach();
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 2 });
    events.length = 0;
    detach();
    expect(events).toEqual([{ kind: "button", button: 3, pressed: false }]);
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    expect(events).toHaveLength(1);
  });

  it("stops listening when detached", () => {
    const { canvas, events, detach } = attach();
    detach();
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    wheel(canvas, { deltaY: 100 });
    expect(events).toEqual([]);
  });
});

describe("the keysyms a browser key names", () => {
  it("names named keys, ASCII and Latin-1 characters, and higher Unicode characters", () => {
    expect(KEYSYMS.Escape).toBe(0xff1b);
    expect(KEYSYMS.PrintScreen).toBe(0xff61);
    expect(KEYSYMS.F1).toBe(0xffbe);
    expect(KEYSYMS.F12).toBe(0xffc9);
    expect(KEYSYMS.Insert).toBe(0xff63);
    expect(KEYSYMS.CapsLock).toBe(0xffe5);
    expect(KEYSYMS.Pause).toBe(0xff13);
    expect(keysymFor("PrintScreen")).toBe(0xff61);
    expect(keysymFor("Enter")).toBe(0xff0d);
    expect(keysymFor("a")).toBe(0x61);
    expect(keysymFor("!")).toBe(0x21);
    // Latin-1 characters use their own keysym, not the Unicode range.
    expect(keysymFor("é")).toBe(0xe9);
    expect(keysymFor(" ")).toBe(0x20);
    expect(keysymFor("\u00a0")).toBe(0xa0);
    expect(keysymFor("\u00ff")).toBe(0xff);
    // Higher characters use the Unicode keysym range.
    expect(keysymFor("你")).toBe(0x01004f60);
    expect(keysymFor("😀")).toBe(0x0101f600);
    // C1 controls and DEL are neither text nor keys.
    expect(keysymFor("\u007f")).toBeNull();
    expect(keysymFor("\u0080")).toBeNull();
    expect(keysymFor("\u009f")).toBeNull();
    // The text path only accepts named and ASCII keys, so accented and
    // non-ASCII characters stay text unless a modifier names them.
    expect(keysymFor("é", { unicode: false })).toBeNull();
    expect(keysymFor("你", { unicode: false })).toBeNull();
    expect(keysymFor("Unidentified")).toBeNull();
    expect(keysymFor("")).toBeNull();
  });
});

describe("the picture's own gestures", () => {
  it("sends a touch tap when the finger lifts, so a pinch never clicks first", () => {
    const { canvas, events } = attach();
    touch(canvas, "pointerdown", 1, 330, 220);
    expect(events).toEqual([]);
    touch(canvas, "pointerup", 1, 330, 220);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("turns a second finger into a pinch without clicking the desktop", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas, events } = attach(() => true, view);
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 400, 300);
    expect(events).toEqual([]);

    // The fingers spread from 100px apart to 150px, so the picture grows by
    // half; the centre moves right by 25px, so the picture pans with it.
    touch(canvas, "pointermove", 2, 450, 300);
    expect(view.zoomAt).toHaveBeenCalledWith(1.5, 375, 300);
    expect(view.panBy).toHaveBeenCalledWith(25, 0);
    expect(events).toEqual([]);
  });

  it("keeps a watched pinch running when an inert third finger is cancelled", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas, events } = attach(() => false, view);
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 400, 300);
    touch(canvas, "pointerdown", 3, 500, 300);
    touch(canvas, "pointermove", 2, 450, 300);
    expect(view.zoomAt).toHaveBeenLastCalledWith(1.5, 375, 300);
    vi.mocked(view.zoomAt).mockClear();
    vi.mocked(view.panBy).mockClear();

    // The third finger's cancel must not end the active pinch.
    touch(canvas, "pointercancel", 3, 500, 300);
    touch(canvas, "pointermove", 2, 500, 300);
    expect(view.zoomAt).toHaveBeenLastCalledWith(200 / 150, 400, 300);
    expect(view.panBy).toHaveBeenLastCalledWith(25, 0);
    expect(events).toEqual([]);
  });

  it("sends a touch drag once the finger leaves the tap slop", () => {
    const { canvas, events } = attach();
    touch(canvas, "pointerdown", 1, 330, 220);
    touch(canvas, "pointermove", 1, 335, 220);
    expect(events).toEqual([]);
    touch(canvas, "pointermove", 1, 340, 220);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 660, y: 400 },
    ]);
    touch(canvas, "pointerup", 1, 340, 220);
    expect(events.slice(-2)).toEqual([
      { kind: "pointer", x: 660, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("starts a drag exactly at the touch slop and keeps a shorter move a tap", () => {
    const exact = attach();
    touch(exact.canvas, "pointerdown", 1, 330, 220);
    touch(exact.canvas, "pointermove", 1, 336, 220);
    expect(exact.events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 652, y: 400 },
    ]);
    touch(exact.canvas, "pointerup", 1, 336, 220);
    expect(exact.events.at(-1)).toEqual({ kind: "button", button: 1, pressed: false });

    // One pixel under the slop stays a tap and clicks at the finger.
    const tap = attach();
    touch(tap.canvas, "pointerdown", 1, 330, 220);
    touch(tap.canvas, "pointermove", 1, 335, 220);
    touch(tap.canvas, "pointerup", 1, 335, 220);
    expect(tap.events.filter((event) => event.kind === "button")).toEqual([
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("pans a watched picture with one finger and sends nothing", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas, events } = attach(() => false, view);
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointermove", 1, 320, 330);
    expect(view.panBy).toHaveBeenCalledWith(20, 30);
    expect(events).toEqual([]);
  });

  it("zooms a watched picture under the wheel", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas, events } = attach(() => false, view);
    const event = wheel(canvas, { deltaY: -50 });
    expect(view.zoomAt).toHaveBeenCalledTimes(1);
    expect(vi.mocked(view.zoomAt).mock.calls[0]?.[0]).toBeGreaterThan(1);
    expect(event.defaultPrevented).toBe(true);
    expect(events).toEqual([]);
  });

  it("keeps the plain wheel for a controlled desktop and takes Ctrl for the picture", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas, events } = attach(() => true, view);
    wheel(canvas, { deltaY: 100 });
    expect(events.at(-1)).toEqual({ kind: "wheel", delta: 2 });
    expect(view.zoomAt).not.toHaveBeenCalled();

    const zoom = wheel(canvas, { deltaY: -100, ctrlKey: true });
    expect(view.zoomAt).toHaveBeenCalledTimes(1);
    expect(zoom.defaultPrevented).toBe(true);
  });

  it("keeps a watched mouse drag panning only until its release", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas } = attach(() => false, view);
    const capture = vi.fn();
    Object.defineProperty(canvas, "setPointerCapture", {
      configurable: true,
      value: capture,
    });
    pointer(canvas, "pointerdown", { clientX: 100, clientY: 100, button: 0, pointerId: 4 });
    expect(capture).toHaveBeenCalledWith(4);
    pointer(canvas, "pointermove", { clientX: 110, clientY: 100, pointerId: 4 });
    // The release lands outside the canvas; capture still delivers it, and
    // the next hover must not move the picture again.
    pointer(canvas, "pointerup", { clientX: 300, clientY: 300, button: 0, pointerId: 4 });
    pointer(canvas, "pointermove", { clientX: 320, clientY: 320, pointerId: 4 });
    expect(vi.mocked(view.panBy).mock.calls).toEqual([[10, 0]]);
  });

  it("clears a watched pan when the browser cancels its pointer", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas } = attach(() => false, view);
    pointer(canvas, "pointerdown", { clientX: 100, clientY: 100, button: 0, pointerId: 5 });
    pointer(canvas, "pointercancel", { clientX: 100, clientY: 100, pointerId: 5 });
    pointer(canvas, "pointermove", { clientX: 150, clientY: 100, pointerId: 5 });
    expect(view.panBy).not.toHaveBeenCalled();
  });

  it("moves a watched picture with the arrow keys and leaves a controlled one to the input bridge", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas } = attach(() => false, view);
    const left = new KeyboardEvent("keydown", { key: "ArrowLeft", cancelable: true });
    canvas.dispatchEvent(left);
    expect(view.panBy).toHaveBeenLastCalledWith(40, 0);
    expect(left.defaultPrevented).toBe(true);
    canvas.dispatchEvent(
      new KeyboardEvent("keydown", { key: "ArrowDown", shiftKey: true, cancelable: true }),
    );
    expect(view.panBy).toHaveBeenLastCalledWith(0, -120);

    const controlled = attach(() => true, view);
    const arrow = new KeyboardEvent("keydown", { key: "ArrowLeft", cancelable: true });
    controlled.canvas.dispatchEvent(arrow);
    expect(view.panBy).toHaveBeenCalledTimes(2);
    expect(arrow.defaultPrevented).toBe(false);
  });

  it("zooms a watched picture on a double click and leaves a controlled one alone", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const watched = attach(() => false, view);
    watched.canvas.dispatchEvent(
      new MouseEvent("dblclick", { clientX: 300, clientY: 300, cancelable: true }),
    );
    expect(view.toggleZoom).toHaveBeenCalledWith(300, 300);

    const controlled = attach(() => true, view);
    controlled.canvas.dispatchEvent(
      new MouseEvent("dblclick", { clientX: 300, clientY: 300, cancelable: true }),
    );
    expect(view.toggleZoom).toHaveBeenCalledTimes(1);
  });

  it("toggles a watched picture's zoom on two quick taps without sending input", () => {
    vi.useFakeTimers();
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas, events } = attach(() => false, view);
    // A single tap does nothing yet.
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerup", 1, 300, 300);
    expect(view.toggleZoom).not.toHaveBeenCalled();
    // A second quick tap near the first toggles around that point.
    touch(canvas, "pointerdown", 2, 304, 301);
    touch(canvas, "pointerup", 2, 304, 301);
    expect(view.toggleZoom).toHaveBeenCalledWith(304, 301);
    expect(events).toEqual([]);

    // Two taps too far apart in time do not form a double tap.
    touch(canvas, "pointerdown", 3, 300, 300);
    touch(canvas, "pointerup", 3, 300, 300);
    vi.advanceTimersByTime(DOUBLE_TAP_MS + 1);
    touch(canvas, "pointerdown", 4, 300, 300);
    touch(canvas, "pointerup", 4, 300, 300);
    expect(view.toggleZoom).toHaveBeenCalledTimes(1);

    // Two taps too far apart in place do not form a double tap either.
    const far = attach(() => false, view);
    touch(far.canvas, "pointerdown", 5, 300, 300);
    touch(far.canvas, "pointerup", 5, 300, 300);
    touch(far.canvas, "pointerdown", 6, 500, 300);
    touch(far.canvas, "pointerup", 6, 500, 300);
    expect(view.toggleZoom).toHaveBeenCalledTimes(1);

    // A watched pan between two taps cancels the pending double tap.
    const panned = attach(() => false, view);
    touch(panned.canvas, "pointerdown", 7, 300, 300);
    touch(panned.canvas, "pointerup", 7, 300, 300);
    touch(panned.canvas, "pointerdown", 8, 300, 300);
    touch(panned.canvas, "pointermove", 8, 360, 300);
    touch(panned.canvas, "pointerup", 8, 360, 300);
    touch(panned.canvas, "pointerdown", 9, 360, 300);
    touch(panned.canvas, "pointerup", 9, 360, 300);
    expect(view.toggleZoom).toHaveBeenCalledTimes(1);
  });

  it("does not hand the second tap's tiny movement to inertia before toggling a watched zoom", () => {
    vi.useFakeTimers();
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const onPanEnd = vi.fn();
    const { canvas } = attach(() => false, view, { onPanEnd });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerup", 1, 300, 300);
    // The second tap jitters under the touch slop but still toggles the zoom;
    // the lift must not start an inertia glide over the zoom transition.
    touch(canvas, "pointerdown", 2, 304, 301);
    touch(canvas, "pointermove", 2, 306, 301);
    touch(canvas, "pointerup", 2, 306, 301);
    expect(view.toggleZoom).toHaveBeenCalledWith(306, 301);
    expect(view.panBy).toHaveBeenCalledWith(2, 0);
    expect(onPanEnd).not.toHaveBeenCalled();
  });

  it("toggles once when a touch double tap is followed by the browser's synthesized dblclick", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas } = attach(() => false, view);
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerup", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 302, 301);
    touch(canvas, "pointerup", 2, 302, 301);
    expect(view.toggleZoom).toHaveBeenCalledTimes(1);
    // Chromium synthesizes a mouse dblclick after two quick taps; it belongs
    // to the double tap the adapter already toggled once.
    const synthesized = new MouseEvent("dblclick", {
      clientX: 302,
      clientY: 301,
      cancelable: true,
    });
    canvas.dispatchEvent(synthesized);
    expect(synthesized.defaultPrevented).toBe(true);
    expect(view.toggleZoom).toHaveBeenCalledTimes(1);

    // A real mouse double click still toggles the watched picture once.
    const mouseView: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const mouse = attach(() => false, mouseView);
    for (const pointerId of [5, 6]) {
      pointer(mouse.canvas, "pointerdown", {
        clientX: 100,
        clientY: 100,
        button: 0,
        pointerId,
      });
      pointer(mouse.canvas, "pointerup", {
        clientX: 100,
        clientY: 100,
        button: 0,
        pointerId,
      });
    }
    mouse.canvas.dispatchEvent(
      new MouseEvent("dblclick", { clientX: 100, clientY: 100, cancelable: true }),
    );
    expect(mouseView.toggleZoom).toHaveBeenCalledTimes(1);
  });

  it("zooms a watched picture with the plus, minus, and zero keys", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
      zoomStep: vi.fn(),
      toggleFitHundred: vi.fn(),
    };
    const { canvas } = attach(() => false, view);
    const press = (key: string, shiftKey = false) => {
      const event = new KeyboardEvent("keydown", { key, shiftKey, cancelable: true });
      canvas.dispatchEvent(event);
      return event;
    };
    expect(press("+", true).defaultPrevented).toBe(true);
    expect(view.zoomStep).toHaveBeenLastCalledWith(1);
    expect(press("-").defaultPrevented).toBe(true);
    expect(view.zoomStep).toHaveBeenLastCalledWith(-1);
    expect(press("0").defaultPrevented).toBe(true);
    expect(view.toggleFitHundred).toHaveBeenCalledTimes(1);

    // A controlled picture keeps the keys for the desktop's keyboard.
    const controlled = attach(() => true, view);
    const plus = new KeyboardEvent("keydown", { key: "+", cancelable: true });
    controlled.canvas.dispatchEvent(plus);
    expect(plus.defaultPrevented).toBe(false);
    expect(view.zoomStep).toHaveBeenCalledTimes(2);
  });
});

describe("direct touch beyond a tap", () => {
  const view: ScreenView = {
    zoomAt: vi.fn(),
    panBy: vi.fn(),
    toggleZoom: vi.fn(),
  };

  it("long-presses into a right click with a progress ring and vibration, never a left click", () => {
    vi.useFakeTimers();
    const vibrate = vi.fn();
    Object.defineProperty(navigator, "vibrate", { configurable: true, value: vibrate });
    try {
      const onLongPress = vi.fn();
      const onRipple = vi.fn();
      const { canvas, events } = attach(() => true, view, { onLongPress, onRipple });
      touch(canvas, "pointerdown", 1, 330, 220);
      vi.advanceTimersByTime(LONG_PRESS_ARM_MS - 1);
      expect(onLongPress).not.toHaveBeenCalled();
      // At the arm point the ring starts from zero.
      vi.advanceTimersByTime(1);
      expect(onLongPress).toHaveBeenLastCalledWith({ progress: 0, x: 640, y: 400 });
      // It fills linearly between the arm and the click.
      vi.advanceTimersByTime(100);
      const mid = onLongPress.mock.lastCall?.[0] as { progress: number };
      expect(mid.progress).toBeGreaterThan(0);
      expect(mid.progress).toBeLessThan(1);
      vi.advanceTimersByTime(LONG_PRESS_MS - LONG_PRESS_ARM_MS - 100);
      expect(vibrate).toHaveBeenCalledWith(12);
      expect(onLongPress).toHaveBeenLastCalledWith({ progress: 1, x: 640, y: 400 });
      expect(onRipple).toHaveBeenLastCalledWith({ kind: "right", x: 640, y: 400 });
      expect(events.filter((event) => event.kind === "button")).toEqual([
        { kind: "button", button: 3, pressed: true },
        { kind: "button", button: 3, pressed: false },
      ]);

      // Lifting the finger clears the ring and does not click left.
      touch(canvas, "pointerup", 1, 330, 220);
      expect(onLongPress).toHaveBeenLastCalledWith(null);
      expect(events.some((event) => event.kind === "button" && event.button === 1)).toBe(false);
    } finally {
      Reflect.deleteProperty(navigator, "vibrate");
    }
  });

  it("cancels the long press when the finger moves and turns it into a left drag", () => {
    vi.useFakeTimers();
    const onLongPress = vi.fn();
    const onRipple = vi.fn();
    const { canvas, events } = attach(() => true, view, { onLongPress, onRipple });
    touch(canvas, "pointerdown", 1, 330, 220);
    vi.advanceTimersByTime(LONG_PRESS_ARM_MS);
    expect(onLongPress).toHaveBeenLastCalledWith({ progress: 0, x: 640, y: 400 });

    touch(canvas, "pointermove", 1, 340, 220);
    expect(onLongPress).toHaveBeenLastCalledWith(null);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 660, y: 400 },
    ]);
    vi.advanceTimersByTime(LONG_PRESS_MS);
    expect(events.some((event) => event.kind === "button" && event.button === 3)).toBe(false);
    expect(onRipple).not.toHaveBeenCalled();

    touch(canvas, "pointerup", 1, 340, 220);
    expect(events.slice(-2)).toEqual([
      { kind: "pointer", x: 660, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onRipple).not.toHaveBeenCalled();
  });

  it("sends wheel turns from a one-finger drag in scrolling mode, with both axes and direction reset", () => {
    const onRipple = vi.fn();
    const { canvas, events } = attach(() => true, view, {
      scrollMode: () => true,
      wheelX: () => true,
      onRipple,
    });
    touch(canvas, "pointerdown", 1, 330, 220);
    // A diagonal drag up and to the right: wheel deltas are the opposite of
    // the finger's natural scroll (up => positive deltaY, right => negative dx).
    touch(canvas, "pointermove", 1, 380, 170);
    expect(events).toEqual([{ kind: "wheel", delta: 1, dx: -1 }]);
    // Turning the vertical direction drops the old residual; the next 50px
    // down in total is one opposite notch.
    touch(canvas, "pointermove", 1, 380, 190);
    expect(events).toHaveLength(1);
    touch(canvas, "pointermove", 1, 380, 220);
    expect(events).toEqual([
      { kind: "wheel", delta: 1, dx: -1 },
      { kind: "wheel", delta: -1 },
    ]);
    expect(events.every((event) => event.kind === "wheel")).toBe(true);
    touch(canvas, "pointerup", 1, 380, 220);
    expect(onRipple).not.toHaveBeenCalled();

    // A tap still clicks left at the touch point.
    touch(canvas, "pointerdown", 2, 330, 220);
    touch(canvas, "pointerup", 2, 330, 220);
    expect(events.slice(-4)).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onRipple).toHaveBeenCalledWith({ kind: "left", x: 640, y: 400 });
  });

  it("reports a left-click ripple for a touch tap but leaves a mouse click alone", () => {
    const onRipple = vi.fn();
    const { canvas, events } = attach(() => true, view, { onRipple });
    touch(canvas, "pointerdown", 1, 330, 220);
    touch(canvas, "pointerup", 1, 330, 220);
    expect(onRipple).toHaveBeenCalledWith({ kind: "left", x: 640, y: 400 });
    expect(events.filter((event) => event.kind === "button")).toEqual([
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0, pointerId: 3 });
    pointer(canvas, "pointerup", { clientX: 330, clientY: 220, button: 0, pointerId: 3 });
    expect(onRipple).toHaveBeenCalledTimes(1);
  });

  it("acts on a pen as direct touch without asking for the soft keyboard", () => {
    const focusInput = vi.fn();
    const onRipple = vi.fn();
    const { canvas, events } = attach(() => true, view, {
      focusInput,
      onRipple,
      // A pen is direct even while the touch language is the trackpad.
      touchMode: () => "trackpad",
    });
    touch(canvas, "pointerdown", 1, 100, 100, undefined, "pen");
    touch(canvas, "pointerup", 1, 100, 100, undefined, "pen");
    expect(focusInput).not.toHaveBeenCalled();
    // The pen clicked under its tip, not at the virtual cursor's center.
    expect(events).toEqual([
      { kind: "pointer", x: 180, y: 160 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 180, y: 160 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onRipple).toHaveBeenLastCalledWith({ kind: "left", x: 180, y: 160 });
  });

  it("long-presses a pen into a right click while the touch mode is trackpad", () => {
    vi.useFakeTimers();
    const focusInput = vi.fn();
    const onLongPress = vi.fn();
    const onRipple = vi.fn();
    const { canvas, events } = attach(() => true, view, {
      focusInput,
      onLongPress,
      onRipple,
      touchMode: () => "trackpad",
    });
    touch(canvas, "pointerdown", 1, 330, 220, undefined, "pen");
    vi.advanceTimersByTime(LONG_PRESS_ARM_MS);
    expect(onLongPress).toHaveBeenLastCalledWith({ progress: 0, x: 640, y: 400 });
    vi.advanceTimersByTime(LONG_PRESS_MS - LONG_PRESS_ARM_MS);
    expect(onLongPress).toHaveBeenLastCalledWith({ progress: 1, x: 640, y: 400 });
    expect(onRipple).toHaveBeenLastCalledWith({ kind: "right", x: 640, y: 400 });
    expect(events.filter((event) => event.kind === "button")).toEqual([
      { kind: "button", button: 3, pressed: true },
      { kind: "button", button: 3, pressed: false },
    ]);
    // The pen still presses under its tip rather than at the virtual cursor.
    expect(events[0]).toEqual({ kind: "pointer", x: 640, y: 400 });
    touch(canvas, "pointerup", 1, 330, 220, undefined, "pen");
    expect(onLongPress).toHaveBeenLastCalledWith(null);
    expect(focusInput).not.toHaveBeenCalled();
  });

  it("cancels a direct drag when scrolling mode toggles mid-gesture", () => {
    let scroll = false;
    const onRipple = vi.fn();
    const { canvas, events, flush } = attach(() => true, view, {
      scrollMode: () => scroll,
      onRipple,
    });
    touch(canvas, "pointerdown", 1, 330, 220);
    touch(canvas, "pointermove", 1, 340, 220);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 660, y: 400 },
    ]);
    events.length = 0;

    scroll = true;
    flush();
    // The held left button is released before the mode changes, and the lift
    // that follows does not click.
    expect(events).toEqual([
      { kind: "pointer", x: 660, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    touch(canvas, "pointerup", 1, 340, 220);
    expect(events).toHaveLength(2);
    expect(onRipple).not.toHaveBeenCalled();

    // The next drag scrolls instead of moving the pointer.
    touch(canvas, "pointerdown", 2, 300, 200);
    touch(canvas, "pointermove", 2, 300, 150);
    expect(events.at(-1)).toEqual({ kind: "wheel", delta: 1 });
  });
});

describe("trackpad mode", () => {
  const view = () => ({
    zoomAt: vi.fn(),
    panBy: vi.fn(),
    toggleZoom: vi.fn(),
  });

  it("moves the virtual cursor relatively, coalesces moves per frame, and clamps at the edge", () => {
    const frames = manualFrames();
    const onCursor = vi.fn();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onCursor,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    // The cursor starts centered whatever point of the canvas the finger
    // touched.
    expect(onCursor).toHaveBeenLastCalledWith({ x: 640, y: 400 });
    touch(canvas, "pointermove", 1, 305, 300);
    touch(canvas, "pointermove", 1, 310, 300);
    // Two moves before a frame coalesce into one 10 CSS px (20 display px)
    // delta, accelerated by the pointer curve.
    expect(frames.request).toHaveBeenCalledTimes(1);
    expect(events).toEqual([]);
    frames.flush();
    expect(onCursor).toHaveBeenLastCalledWith({ x: 663, y: 400 });
    expect(events).toEqual([{ kind: "pointer", x: 663, y: 400 }]);

    // A fast flick covers most of the display and stops on its last pixel.
    touch(canvas, "pointermove", 1, 410, 300);
    frames.flush();
    expect(onCursor).toHaveBeenLastCalledWith({ x: 1279, y: 400 });
    expect(events.at(-1)).toEqual({ kind: "pointer", x: 1279, y: 400 });
    // Further movement while clamped neither redraws nor floods the wire.
    const sent = events.length;
    const drawn = onCursor.mock.calls.length;
    touch(canvas, "pointermove", 1, 420, 300);
    frames.flush();
    expect(events).toHaveLength(sent);
    expect(onCursor).toHaveBeenCalledTimes(drawn);
    detach();
  });

  it("clicks at the cursor on a single tap and sends two click pairs on a double tap", () => {
    const onRipple = vi.fn();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onRipple,
    });
    // The finger's own canvas point does not move the cursor.
    touch(canvas, "pointerdown", 1, 100, 100);
    touch(canvas, "pointerup", 1, 100, 100);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onRipple).toHaveBeenLastCalledWith({ kind: "left", x: 640, y: 400 });
    events.length = 0;

    touch(canvas, "pointerdown", 2, 500, 350);
    touch(canvas, "pointerup", 2, 500, 350);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onRipple).toHaveBeenCalledTimes(2);
    detach();
  });

  it("drags after a quick second touch and releases without a stray click", () => {
    const frames = manualFrames();
    const onRipple = vi.fn();
    const onCursor = vi.fn();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onRipple,
      onCursor,
    });
    touch(canvas, "pointerdown", 1, 200, 200);
    touch(canvas, "pointerup", 1, 200, 200);
    expect(onRipple).toHaveBeenCalledTimes(1);
    events.length = 0;

    // A quick second touch that moves > slop holds the left button at the
    // cursor and drags; it must not send a second click on lift.
    touch(canvas, "pointerdown", 2, 200, 200);
    touch(canvas, "pointermove", 2, 210, 200);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
    ]);
    frames.flush();
    expect(events.at(-1)).toEqual({ kind: "pointer", x: 663, y: 400 });
    expect(onCursor).toHaveBeenLastCalledWith({ x: 663, y: 400 });
    touch(canvas, "pointerup", 2, 210, 200);
    expect(events.slice(-2)).toEqual([
      { kind: "pointer", x: 663, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(events.filter((event) => event.kind === "button")).toEqual([
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onRipple).toHaveBeenCalledTimes(1);
    detach();
  });

  it("starts tap-and-drag after holding the second touch, then moves and releases", () => {
    vi.useFakeTimers();
    const frames = manualFrames();
    const onRipple = vi.fn();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onRipple,
    });
    touch(canvas, "pointerdown", 1, 200, 200);
    touch(canvas, "pointerup", 1, 200, 200);
    events.length = 0;

    touch(canvas, "pointerdown", 2, 200, 200);
    expect(events).toEqual([]);
    vi.advanceTimersByTime(LONG_PRESS_ARM_MS);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
    ]);
    touch(canvas, "pointermove", 2, 210, 200);
    frames.flush();
    expect(events.at(-1)).toEqual({ kind: "pointer", x: 663, y: 400 });
    touch(canvas, "pointerup", 2, 210, 200);
    expect(events.slice(-2)).toEqual([
      { kind: "pointer", x: 663, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onRipple).toHaveBeenCalledTimes(1);
    detach();
  });

  it("right-clicks at the cursor on a short still two-finger tap and ignores the remaining finger", () => {
    const onRipple = vi.fn();
    const onPanEnd = vi.fn();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onRipple,
      onPanEnd,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 400, 300);
    expect(events).toEqual([]);
    touch(canvas, "pointerup", 1, 300, 300);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 3, pressed: true },
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 3, pressed: false },
    ]);
    expect(onRipple).toHaveBeenLastCalledWith({ kind: "right", x: 640, y: 400 });
    expect(onPanEnd).not.toHaveBeenCalled();

    events.length = 0;
    touch(canvas, "pointermove", 2, 350, 300);
    touch(canvas, "pointerup", 2, 350, 300);
    expect(events).toEqual([]);
    expect(onRipple).toHaveBeenCalledTimes(1);
    detach();
  });

  it("scrolls with two fingers on both axes without clicking or zooming", () => {
    const screenView = view();
    const onRipple = vi.fn();
    const { canvas, events, detach } = attach(() => true, screenView, {
      touchMode: () => "trackpad",
      wheelX: () => true,
      onRipple,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 400, 300);
    // Moving both fingers up 45px stays under the 15% distance change at
    // every intermediate event, so it scrolls instead of pinching.
    touch(canvas, "pointermove", 1, 300, 255);
    touch(canvas, "pointermove", 2, 400, 255);
    expect(events).toEqual([{ kind: "wheel", delta: 1 }]);
    expect(screenView.zoomAt).not.toHaveBeenCalled();
    expect(onRipple).not.toHaveBeenCalled();
    touch(canvas, "pointerup", 1, 300, 255);
    touch(canvas, "pointerup", 2, 400, 255);
    expect(events.some((event) => event.kind === "button")).toBe(false);
    events.length = 0;

    // Two fingers moving right scroll the other way on the horizontal axis.
    touch(canvas, "pointerdown", 3, 300, 300);
    touch(canvas, "pointerdown", 4, 300, 400);
    touch(canvas, "pointermove", 3, 350, 300);
    touch(canvas, "pointermove", 4, 350, 400);
    expect(events).toEqual([{ kind: "wheel", delta: 0, dx: -1 }]);
    expect(screenView.zoomAt).not.toHaveBeenCalled();
    expect(onRipple).not.toHaveBeenCalled();
    detach();
  });

  it("pinches locally only once the finger distance changes 15%, with no wheel or click", () => {
    const screenView = view();
    const onRipple = vi.fn();
    const onPanEnd = vi.fn();
    const { canvas, events, detach } = attach(() => true, screenView, {
      touchMode: () => "trackpad",
      onRipple,
      onPanEnd,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 400, 300);
    // 100 -> 105 is only 5%: still undecided, so no zoom, pan, or wheel.
    touch(canvas, "pointermove", 2, 405, 300);
    expect(screenView.zoomAt).not.toHaveBeenCalled();
    expect(screenView.panBy).not.toHaveBeenCalled();
    expect(events).toEqual([]);
    // 100 -> 115 is exactly 15%: a local pinch around the centre, and the
    // centre's move pans the picture locally. No wheel and no right-click.
    touch(canvas, "pointermove", 2, 415, 300);
    expect(screenView.zoomAt).toHaveBeenLastCalledWith(115 / 100, 357.5, 300);
    expect(screenView.panBy).toHaveBeenLastCalledWith(7.5, 0);
    touch(canvas, "pointermove", 2, 440, 300);
    expect(screenView.zoomAt).toHaveBeenLastCalledWith(140 / 115, 370, 300);
    expect(screenView.panBy).toHaveBeenLastCalledWith(12.5, 0);
    expect(events).toEqual([]);
    expect(onRipple).not.toHaveBeenCalled();

    touch(canvas, "pointerup", 1, 300, 300);
    // The remaining finger is inert: no cursor move, click, or right-click.
    touch(canvas, "pointermove", 2, 500, 500);
    touch(canvas, "pointerup", 2, 500, 500);
    expect(events).toEqual([]);
    expect(onRipple).not.toHaveBeenCalled();
    expect(onPanEnd).toHaveBeenCalledTimes(1);
    detach();
  });

  it("clears the cursor and releases a held drag when the mode or control changes", () => {
    const frames = manualFrames();
    let mode: TouchMode = "trackpad";
    let controlled = true;
    const onCursor = vi.fn();
    const { canvas, events, detach, flush } = attach(() => controlled, view(), {
      touchMode: () => mode,
      onCursor,
    });
    // First tap click, then a quick second touch that drags and holds the
    // left button.
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerup", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 300, 300);
    touch(canvas, "pointermove", 2, 310, 300);
    frames.flush();
    expect(events.at(-1)).toEqual({ kind: "pointer", x: 663, y: 400 });
    expect(events.some((event) => event.kind === "button" && event.pressed)).toBe(true);
    events.length = 0;

    // Switching to direct touch mid-gesture releases the button at the cursor
    // and removes the cursor; lifting the old finger clicks nothing.
    mode = "direct";
    flush();
    expect(events).toEqual([
      { kind: "pointer", x: 663, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onCursor).toHaveBeenLastCalledWith(null);
    events.length = 0;
    touch(canvas, "pointerup", 2, 310, 300);
    expect(events).toEqual([]);

    // Back in trackpad mode the cursor starts centered again; losing control
    // clears it without leaving a remote press.
    mode = "trackpad";
    flush();
    expect(onCursor).toHaveBeenLastCalledWith({ x: 640, y: 400 });
    touch(canvas, "pointerdown", 3, 300, 300);
    expect(onCursor).toHaveBeenLastCalledWith({ x: 640, y: 400 });
    controlled = false;
    flush();
    expect(onCursor).toHaveBeenLastCalledWith(null);
    events.length = 0;
    touch(canvas, "pointerup", 3, 300, 300);
    expect(events).toEqual([]);
    detach();
  });

  it("buffers a first touch's movement until the slop and drops a tap's jitter", () => {
    const frames = manualFrames();
    const onCursor = vi.fn();
    const onCursorMotion = vi.fn();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onCursor,
      onCursorMotion,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    // Five pixels is under the slop: no frame is requested and the cursor
    // stays put even if the finger lifts as a tap.
    touch(canvas, "pointermove", 1, 305, 300);
    expect(frames.request).not.toHaveBeenCalled();
    expect(onCursorMotion).not.toHaveBeenCalled();
    touch(canvas, "pointerup", 1, 305, 300);
    expect(frames.request).not.toHaveBeenCalled();
    expect(onCursor).toHaveBeenLastCalledWith({ x: 640, y: 400 });
    expect(events.filter((event) => event.kind === "pointer")).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "pointer", x: 640, y: 400 },
    ]);
    expect(events.filter((event) => event.kind === "button")).toEqual([
      { kind: "button", button: 1, pressed: true },
      { kind: "button", button: 1, pressed: false },
    ]);

    // Once the finger leaves the slop the buffered movement moves the cursor
    // in one frame, and the panel is told the finger is driving it.
    events.length = 0;
    touch(canvas, "pointerdown", 2, 300, 300);
    touch(canvas, "pointermove", 2, 310, 300);
    expect(frames.request).toHaveBeenCalledTimes(1);
    expect(onCursorMotion).toHaveBeenLastCalledWith(true);
    frames.flush();
    expect(onCursor).toHaveBeenLastCalledWith({ x: 663, y: 400 });
    touch(canvas, "pointerup", 2, 310, 300);
    expect(onCursorMotion).toHaveBeenLastCalledWith(false);
    detach();
  });

  it("does not apply a buffered cursor frame when a second finger lands", () => {
    const frames = manualFrames();
    const onCursor = vi.fn();
    const onCursorMotion = vi.fn();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onCursor,
      onCursorMotion,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointermove", 1, 310, 300);
    expect(frames.request).toHaveBeenCalledTimes(1);
    expect(onCursorMotion).toHaveBeenLastCalledWith(true);
    // The second finger drops the pending frame instead of flushing it, so
    // the cursor does not jump before the two-finger gesture begins.
    touch(canvas, "pointerdown", 2, 400, 300);
    expect(onCursor).toHaveBeenLastCalledWith({ x: 640, y: 400 });
    expect(onCursorMotion).toHaveBeenLastCalledWith(false);
    frames.flush();
    expect(onCursor).toHaveBeenLastCalledWith({ x: 640, y: 400 });
    expect(events).toEqual([]);
    detach();
  });

  it("does not click after a trackpad finger moved the cursor and returned", () => {
    const frames = manualFrames();
    const { canvas, events, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointermove", 1, 310, 300);
    frames.flush();
    touch(canvas, "pointermove", 1, 300, 300);
    frames.flush();
    touch(canvas, "pointerup", 1, 300, 300);
    expect(events.some((event) => event.kind === "button")).toBe(false);
    expect(events.some((event) => event.kind === "pointer")).toBe(true);
    detach();
  });

  it("starts the virtual cursor at the panel's visible center when one is given", () => {
    const onCursor = vi.fn();
    const { canvas, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onCursor,
      cursorStart: () => ({ x: 200, y: 100 }),
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    expect(onCursor).toHaveBeenLastCalledWith({ x: 200, y: 100 });
    detach();
  });

  it("normalizes cursor acceleration by the frame interval", () => {
    const frames = manualFrames();
    const onCursor = vi.fn();
    const { canvas, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onCursor,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    // 10 CSS px is 20 display px; the first frame keeps the 60Hz calibration.
    touch(canvas, "pointermove", 1, 310, 300);
    frames.flush(1000);
    expect(onCursor).toHaveBeenLastCalledWith({ x: 663, y: 400 });
    // The next 40 display px arrive one 120Hz frame later. The longer gain
    // and shorter interval together match what a 60Hz screen feels like.
    touch(canvas, "pointermove", 1, 330, 300);
    frames.flush(1000 + 1000 / 120);
    expect(onCursor).toHaveBeenLastCalledWith({ x: 805, y: 400 });
    detach();
  });

  it("starts each trackpad gesture with the 60Hz acceleration calibration", () => {
    const frames = manualFrames();
    const onCursor = vi.fn();
    const { canvas, detach } = attach(() => true, view(), {
      touchMode: () => "trackpad",
      onCursor,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointermove", 1, 310, 300);
    frames.flush(1000);
    expect(onCursor).toHaveBeenLastCalledWith({ x: 663, y: 400 });
    touch(canvas, "pointerup", 1, 310, 300);

    // A pause between gestures must not count as one huge frame interval; the
    // first flick of the next gesture uses the same calibration and moves the
    // cursor from where the previous gesture left it.
    touch(canvas, "pointerdown", 2, 300, 300);
    touch(canvas, "pointermove", 2, 310, 300);
    frames.flush(5000);
    expect(onCursor).toHaveBeenLastCalledWith({ x: 686, y: 400 });
    detach();
  });

  it("ignores an inert third finger while two fingers scroll", () => {
    const screenView = view();
    const { canvas, events, detach } = attach(() => true, screenView, {
      touchMode: () => "trackpad",
      wheelX: () => true,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 400, 300);
    // The third finger is inert: its movement neither scrolls nor pinches.
    touch(canvas, "pointerdown", 3, 500, 300);
    touch(canvas, "pointermove", 3, 500, 500);
    expect(events).toEqual([]);
    expect(screenView.zoomAt).not.toHaveBeenCalled();
    // The two active fingers still scroll together.
    touch(canvas, "pointermove", 1, 300, 255);
    touch(canvas, "pointermove", 2, 400, 255);
    expect(events).toEqual([{ kind: "wheel", delta: 1 }]);
    detach();
  });

  it("keeps a two-finger scroll running when an inert third finger is cancelled", () => {
    const screenView = view();
    const { canvas, events, detach } = attach(() => true, screenView, {
      touchMode: () => "trackpad",
      wheelX: () => true,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointerdown", 2, 400, 300);
    touch(canvas, "pointerdown", 3, 500, 300);
    touch(canvas, "pointermove", 1, 300, 255);
    touch(canvas, "pointermove", 2, 400, 255);
    expect(events).toEqual([{ kind: "wheel", delta: 1 }]);
    events.length = 0;

    // The third finger's cancel must not end the active two-finger scroll.
    touch(canvas, "pointercancel", 3, 500, 300);
    touch(canvas, "pointermove", 1, 300, 205);
    touch(canvas, "pointermove", 2, 400, 205);
    expect(events).toEqual([{ kind: "wheel", delta: 1 }]);
    detach();
  });
});

describe("local pan inertia input", () => {
  it("reports a watched mouse drag's release velocity and sends nothing remote", () => {
    const screenView = { zoomAt: vi.fn(), panBy: vi.fn(), toggleZoom: vi.fn() };
    const onPanEnd = vi.fn();
    const { canvas, events, detach } = attach(() => false, screenView, { onPanEnd });
    pointer(canvas, "pointerdown", {
      clientX: 100,
      clientY: 100,
      button: 0,
      pointerId: 1,
      timeStamp: 0,
    });
    pointer(canvas, "pointermove", {
      clientX: 150,
      clientY: 100,
      pointerId: 1,
      timeStamp: 16,
    });
    pointer(canvas, "pointerup", {
      clientX: 150,
      clientY: 100,
      button: 0,
      pointerId: 1,
      timeStamp: 32,
    });
    expect(screenView.panBy).toHaveBeenCalledWith(50, 0);
    expect(onPanEnd).toHaveBeenCalledWith({ x: 3.125, y: 0 });
    expect(events).toEqual([]);

    // Holding still before lifting ends the pan with no velocity.
    pointer(canvas, "pointerdown", {
      clientX: 200,
      clientY: 200,
      button: 0,
      pointerId: 2,
      timeStamp: 300,
    });
    pointer(canvas, "pointermove", {
      clientX: 240,
      clientY: 200,
      pointerId: 2,
      timeStamp: 316,
    });
    pointer(canvas, "pointerup", {
      clientX: 240,
      clientY: 200,
      button: 0,
      pointerId: 2,
      timeStamp: 500,
    });
    expect(onPanEnd).toHaveBeenLastCalledWith({ x: 0, y: 0 });
    detach();
  });

  it("reports a watched one-finger pan's release velocity and keeps the remote input silent", () => {
    const screenView = { zoomAt: vi.fn(), panBy: vi.fn(), toggleZoom: vi.fn() };
    const onPanEnd = vi.fn();
    const { canvas, events, detach } = attach(() => false, screenView, { onPanEnd });
    touch(canvas, "pointerdown", 1, 100, 100, 0);
    touch(canvas, "pointermove", 1, 120, 100, 16);
    touch(canvas, "pointerup", 1, 120, 100, 32);
    expect(screenView.panBy).toHaveBeenCalledWith(20, 0);
    expect(onPanEnd).toHaveBeenCalledWith({ x: 1.25, y: 0 });
    expect(events).toEqual([]);
    detach();
  });
});

describe("detaching during a gesture", () => {
  it("releases a direct touch drag's held left button", () => {
    const { canvas, events, detach } = attach(() => true);
    touch(canvas, "pointerdown", 1, 330, 220);
    touch(canvas, "pointermove", 1, 340, 220);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
      { kind: "pointer", x: 660, y: 400 },
    ]);
    events.length = 0;
    detach();
    expect(events).toEqual([
      { kind: "pointer", x: 660, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("cancels a pending trackpad cursor frame", () => {
    const frames = manualFrames();
    const onCursor = vi.fn();
    const { canvas, events, detach } = attach(() => true, undefined, {
      touchMode: () => "trackpad",
      onCursor,
    });
    touch(canvas, "pointerdown", 1, 300, 300);
    touch(canvas, "pointermove", 1, 310, 300);
    expect(frames.request).toHaveBeenCalledTimes(1);
    detach();
    expect(frames.cancel).toHaveBeenCalled();
    // Even if a browser ran the cancelled callback, a detached adapter sends
    // nothing and does not redraw the cursor.
    frames.flush();
    expect(events).toEqual([]);
    expect(onCursor).toHaveBeenLastCalledWith(null);
  });

  it("clears the long-press ring and timer without sending a late click", () => {
    vi.useFakeTimers();
    const onLongPress = vi.fn();
    const first = attach(() => true, undefined, { onLongPress });
    touch(first.canvas, "pointerdown", 1, 330, 220);
    vi.advanceTimersByTime(LONG_PRESS_ARM_MS);
    expect(onLongPress).toHaveBeenLastCalledWith({ progress: 0, x: 640, y: 400 });
    first.detach();
    expect(onLongPress).toHaveBeenLastCalledWith(null);
    const sent = first.events.length;
    vi.advanceTimersByTime(LONG_PRESS_MS * 2);
    expect(first.events).toHaveLength(sent);
    expect(first.events.some((event) => event.kind === "button")).toBe(false);
  });

  it("releases a trackpad drag's held button and clears the cursor", () => {
    vi.useFakeTimers();
    const onCursor = vi.fn();
    const { canvas, events, detach } = attach(() => true, undefined, {
      touchMode: () => "trackpad",
      onCursor,
    });
    // A tap, then a second touch held long enough to start the drag.
    touch(canvas, "pointerdown", 1, 200, 200);
    touch(canvas, "pointerup", 1, 200, 200);
    events.length = 0;
    touch(canvas, "pointerdown", 2, 200, 200);
    vi.advanceTimersByTime(LONG_PRESS_ARM_MS);
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: true },
    ]);
    detach();
    expect(events.slice(-2)).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onCursor).toHaveBeenLastCalledWith(null);
    const sent = events.length;
    vi.advanceTimersByTime(LONG_PRESS_MS * 2);
    expect(events).toHaveLength(sent);
  });

  it("clears the cursor on blur even when the panel's send wrapper flushes the adapter", () => {
    vi.useFakeTimers();
    const canvas = makeCanvas();
    const events: ControlEvent[] = [];
    const onCursor = vi.fn();
    let attachment: ReturnType<typeof attachInput> | null = null;
    attachment = attachInput(
      canvas,
      (event) => {
        // The panel flushes the adapter before every frame it sends.
        attachment?.flush();
        events.push(event);
      },
      {
        controlled: () => true,
        displaySize: () => ({ width: canvas.width, height: canvas.height }),
        touchMode: () => "trackpad",
        onCursor,
      },
    );
    touch(canvas, "pointerdown", 1, 200, 200);
    touch(canvas, "pointerup", 1, 200, 200);
    events.length = 0;
    touch(canvas, "pointerdown", 2, 200, 200);
    vi.advanceTimersByTime(LONG_PRESS_ARM_MS);
    expect(events).toContainEqual({ kind: "button", button: 1, pressed: true });
    events.length = 0;

    canvas.dispatchEvent(new FocusEvent("blur"));
    expect(events).toEqual([
      { kind: "pointer", x: 640, y: 400 },
      { kind: "button", button: 1, pressed: false },
    ]);
    expect(onCursor).toHaveBeenLastCalledWith(null);
    attachment.detach();
  });
});
