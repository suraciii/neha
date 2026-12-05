import { describe, expect, it, vi } from "vitest";

import { attachInput, type ControlEvent, type ScreenView } from "./input";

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

function attach(controlled: () => boolean = () => true, view?: ScreenView) {
  const canvas = makeCanvas();
  const events: ControlEvent[] = [];
  const detach = attachInput(canvas, (event) => events.push(event), {
    controlled,
    displaySize: () => ({ width: canvas.width, height: canvas.height }),
    view,
  });
  return { canvas, events, detach };
}

// One key event, naming the browser's own `code` so two events of one physical
// key are the same key however the modifiers change the letter.
function pressKey(canvas: HTMLCanvasElement, type: "keydown" | "keyup", key: string, code: string) {
  const event = new KeyboardEvent(type, { key, code });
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

describe("one screen's keyboard and mouse", () => {
  it("sends the keysyms a desktop knows", () => {
    const { canvas, events } = attach();
    const printable = [
      ["a", "KeyA", 0x61],
      ["A", "KeyA", 0x41],
      ["1", "Digit1", 0x31],
      ["!", "Digit1", 0x21],
      [" ", "Space", 0x20],
    ] as const;
    for (const [key, code, keysym] of printable) {
      pressKey(canvas, "keydown", key, code);
      expect(events.at(-1)).toEqual({ kind: "key", keysym, pressed: true });
      pressKey(canvas, "keyup", key, code);
      expect(events.at(-1)).toEqual({ kind: "key", keysym, pressed: false });
    }
    for (const [key, code, keysym] of [
      ["ArrowUp", "ArrowUp", 0xff52],
      ["ArrowDown", "ArrowDown", 0xff54],
      ["ArrowLeft", "ArrowLeft", 0xff51],
      ["ArrowRight", "ArrowRight", 0xff53],
      ["Enter", "Enter", 0xff0d],
      ["Tab", "Tab", 0xff09],
      ["Escape", "Escape", 0xff1b],
      ["Backspace", "Backspace", 0xff08],
      ["Delete", "Delete", 0xffff],
      ["Home", "Home", 0xff50],
      ["End", "End", 0xff57],
      ["PageUp", "PageUp", 0xff55],
      ["PageDown", "PageDown", 0xff56],
    ] as const) {
      pressKey(canvas, "keydown", key, code);
      expect(events.at(-1)).toEqual({ kind: "key", keysym, pressed: true });
      pressKey(canvas, "keyup", key, code);
    }
    // A release names the key the press named, and a key the adapter did not
    // press sends nothing.
    pressKey(canvas, "keyup", "z", "KeyZ");
    expect(events.at(-1)).not.toEqual({ kind: "key", keysym: 0x7a, pressed: false });
  });

  it("releases a letter with the keysym its press sent when Shift went up first", () => {
    // Shift down, A down (the letter is "A"), Shift up (the letter is now
    // "a"), A up. The release must name the keysym the press sent; recomputing
    // it from the changed modifiers would release nothing.
    const { canvas, events } = attach();
    pressKey(canvas, "keydown", "Shift", "ShiftLeft");
    pressKey(canvas, "keydown", "A", "KeyA");
    pressKey(canvas, "keyup", "Shift", "ShiftLeft");
    pressKey(canvas, "keyup", "a", "KeyA");
    expect(events).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: true },
      { kind: "key", keysym: 0x41, pressed: true },
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0x41, pressed: false },
    ]);
  });

  it("maps the modifier keys", () => {
    const { canvas, events } = attach();
    for (const [key, code] of [
      ["Shift", "ShiftLeft"],
      ["Control", "ControlLeft"],
      ["Alt", "AltLeft"],
      ["Meta", "MetaLeft"],
    ] as const) {
      pressKey(canvas, "keydown", key, code);
    }
    expect(events).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: true },
      { kind: "key", keysym: 0xffe3, pressed: true },
      { kind: "key", keysym: 0xffe9, pressed: true },
      { kind: "key", keysym: 0xffeb, pressed: true },
    ]);
    // A held key is pressed once: auto-repeat belongs to the desktop.
    pressKey(canvas, "keydown", "Shift", "ShiftLeft");
    expect(events).toHaveLength(4);
  });

  it("maps the canvas to the display and clamps to its bounds", () => {
    const { canvas, events } = attach();
    // Halfway across the rendered canvas is halfway across the display.
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    expect(events.at(-1)).toEqual({ kind: "pointer", x: 640, y: 400 });
    // A point past the edge lands on the last pixel of the display.
    pointer(canvas, "pointermove", { clientX: 650, clientY: 420 });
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
    const wheel = new WheelEvent("wheel", { clientX: 330, clientY: 220, deltaY: 100 });
    canvas.dispatchEvent(wheel);
    expect(events.at(-1)).toEqual({ kind: "wheel", delta: 2 });
    const up = new WheelEvent("wheel", { clientX: 330, clientY: 220, deltaY: -50 });
    canvas.dispatchEvent(up);
    expect(events.at(-1)).toEqual({ kind: "wheel", delta: -1 });
  });

  it("sends nothing while the viewer does not hold the screen", () => {
    const { canvas, events } = attach(() => false);
    const key = pressKey(canvas, "keydown", "a", "KeyA");
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0 });
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    const wheel = new WheelEvent("wheel", { clientX: 330, clientY: 220, deltaY: 100 });
    canvas.dispatchEvent(wheel);
    expect(events).toEqual([]);
    // The page keeps its own shortcuts while it does not hold the screen.
    expect(key.defaultPrevented).toBe(false);
    expect(wheel.defaultPrevented).toBe(false);
  });

  it("ignores a key while an input method composes it", () => {
    const { canvas, events } = attach();
    const composing = new KeyboardEvent("keydown", { key: "a", code: "KeyA" });
    Object.defineProperty(composing, "isComposing", { value: true });
    canvas.dispatchEvent(composing);
    expect(events).toEqual([]);
    expect(composing.defaultPrevented).toBe(false);
  });

  it("releases every held key and button when the canvas loses focus", () => {
    const { canvas, events } = attach();
    pressKey(canvas, "keydown", "Shift", "ShiftLeft");
    pressKey(canvas, "keydown", "a", "KeyA");
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 0 });
    events.length = 0;
    canvas.dispatchEvent(new FocusEvent("blur"));
    expect(events).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0x61, pressed: false },
      { kind: "button", button: 1, pressed: false },
    ]);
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

  it("releases held input when the page hides", () => {
    const { canvas, events } = attach();
    pressKey(canvas, "keydown", "Shift", "ShiftLeft");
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
    expect(events).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "button", button: 1, pressed: false },
    ]);
  });

  it("releases what it holds before it detaches", () => {
    const { canvas, events, detach } = attach();
    pressKey(canvas, "keydown", "a", "KeyA");
    pointer(canvas, "pointerdown", { clientX: 330, clientY: 220, button: 2 });
    events.length = 0;
    detach();
    expect(events).toEqual([
      { kind: "key", keysym: 0x61, pressed: false },
      { kind: "button", button: 3, pressed: false },
    ]);
    pressKey(canvas, "keydown", "a", "KeyA");
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    expect(events).toHaveLength(2);
  });

  it("stops listening when detached", () => {
    const { canvas, events, detach } = attach();
    detach();
    pressKey(canvas, "keydown", "a", "KeyA");
    pointer(canvas, "pointermove", { clientX: 330, clientY: 220 });
    expect(events).toEqual([]);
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
    const wheel = new WheelEvent("wheel", {
      clientX: 300,
      clientY: 300,
      deltaY: -50,
      cancelable: true,
    });
    canvas.dispatchEvent(wheel);
    expect(view.zoomAt).toHaveBeenCalledTimes(1);
    expect(vi.mocked(view.zoomAt).mock.calls[0]?.[0]).toBeGreaterThan(1);
    expect(wheel.defaultPrevented).toBe(true);
    expect(events).toEqual([]);
  });

  it("keeps the plain wheel for a controlled desktop and takes Ctrl for the picture", () => {
    const view: ScreenView = {
      zoomAt: vi.fn(),
      panBy: vi.fn(),
      toggleZoom: vi.fn(),
    };
    const { canvas, events } = attach(() => true, view);
    const plain = new WheelEvent("wheel", {
      clientX: 330,
      clientY: 220,
      deltaY: 100,
      cancelable: true,
    });
    canvas.dispatchEvent(plain);
    expect(events.at(-1)).toEqual({ kind: "wheel", delta: 2 });
    expect(view.zoomAt).not.toHaveBeenCalled();

    const zoom = new WheelEvent("wheel", {
      clientX: 330,
      clientY: 220,
      deltaY: -100,
      ctrlKey: true,
      cancelable: true,
    });
    canvas.dispatchEvent(zoom);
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

  it("moves a watched picture with the arrow keys", () => {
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
