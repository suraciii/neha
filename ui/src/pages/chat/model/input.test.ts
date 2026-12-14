import { afterEach, describe, expect, it, vi } from "vitest";

import {
  attachInput,
  type ControlEvent,
  type InputOptions,
  KEYSYMS,
  keysymFor,
  type ScreenView,
} from "./input";

afterEach(() => {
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
  init: MouseEventInit & { pointerId?: number },
) {
  const event = new MouseEvent(type, init);
  Object.defineProperty(event, "pointerId", { value: init.pointerId ?? 1 });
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
) {
  const event = new MouseEvent(type, { clientX, clientY, cancelable: true });
  Object.defineProperty(event, "pointerId", { value: pointerId });
  Object.defineProperty(event, "pointerType", { value: "touch" });
  canvas.dispatchEvent(event);
  return event;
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
  it("names named keys, ASCII characters, and modified Unicode characters", () => {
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
    expect(keysymFor("é")).toBe(0x010000e9);
    expect(keysymFor("é", { unicode: false })).toBeNull();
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
});
