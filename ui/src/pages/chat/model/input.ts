import { untrack } from "solid-js";

// The mouse, touch, and wheel gestures a viewer sends while it holds a screen,
// and the reader's own gestures on the picture.
//
// The picture is its own connection and the desktop's own input path; this
// module turns browser pointer events into the events the Computer injects, so
// the frame buffer client never has to expose an input API. A viewer that does
// not hold the screen sends nothing: the Space would drop it, and the page must
// not capture the gestures either. Typing belongs to the hidden text field the
// text input bridge owns, because a mouse and a keyboard have separate focus
// and composition rules.
//
// Watching still has a job for this module: one finger, a mouse drag, or a
// wheel zooms and moves the picture locally. Those gestures never reach the
// desktop, and they work on a read-only Local screen too.

// One input event, as the Computer's `ControlEvent` reads it.
export type ControlEvent =
  | { kind: "pointer"; x: number; y: number }
  | { kind: "button"; button: number; pressed: boolean }
  | { kind: "wheel"; delta: number; dx?: number }
  | { kind: "key"; keysym: number; pressed: boolean }
  | { kind: "text"; text: string };

// What the display holds, in its own pixels.
export interface DisplaySize {
  width: number;
  height: number;
}

// The picture's local view, owned by the panel: gestures ask it to zoom or
// move without this module knowing the picture's size.
export interface ScreenView {
  // Multiplies the picture's scale around one client point.
  zoomAt(factor: number, clientX: number, clientY: number): void;
  // Moves the picture by a client-space delta.
  panBy(dx: number, dy: number): void;
  // Toggles between the whole display and a closer look, around one point.
  toggleZoom(clientX: number, clientY: number): void;
}

export interface InputOptions {
  // Whether this viewer holds the screen right now.
  controlled: () => boolean;
  // The display's pixel size, read when an event is sent: the frame buffer
  // reports it once the desktop answered, and may resize the screen later.
  displaySize: () => DisplaySize | null;
  // The panel's local picture controls. Without them, gestures do nothing.
  view?: ScreenView;
  // Whether the Space speaks horizontal wheel scrolling. A Space that predates
  // it only understands vertical turns, so the residual is not sent.
  wheelX?: () => boolean;
  // Focuses the hidden text field that takes the desktop's typing. A mouse
  // press asks for it; a tap does not, because a phone would open its keyboard
  // every time a finger touched the picture.
  focusInput?: () => void;
}

// What the panel holds to stop or synchronize this adapter.
export interface InputAttachment {
  // Releases every button and stops listening.
  detach(): void;
  // Sends the latest pointer position still waiting for its animation frame.
  flush(): void;
}

// The fixed X keysyms a browser key names. Letters, digits, and punctuation
// are their ASCII code point in `keysymFor`; the named keys are this table.
export const KEYSYMS: Readonly<Record<string, number>> = {
  Enter: 0xff0d,
  Tab: 0xff09,
  Escape: 0xff1b,
  Backspace: 0xff08,
  Delete: 0xffff,
  Home: 0xff50,
  End: 0xff57,
  PageUp: 0xff55,
  PageDown: 0xff56,
  ArrowUp: 0xff52,
  ArrowDown: 0xff54,
  ArrowLeft: 0xff51,
  ArrowRight: 0xff53,
  " ": 0x20,
  Shift: 0xffe1,
  Control: 0xffe3,
  Alt: 0xffe9,
  Meta: 0xffeb,
  Insert: 0xff63,
  CapsLock: 0xffe5,
  PrintScreen: 0xff61,
  Pause: 0xff13,
  F1: 0xffbe,
  F2: 0xffbf,
  F3: 0xffc0,
  F4: 0xffc1,
  F5: 0xffc2,
  F6: 0xffc3,
  F7: 0xffc4,
  F8: 0xffc5,
  F9: 0xffc6,
  F10: 0xffc7,
  F11: 0xffc8,
  F12: 0xffc9,
};

export interface KeysymOptions {
  // Whether a non-ASCII character becomes its Unicode keysym. A text path
  // wants only keys that have a fixed X keysym; a modified key asks for the
  // Unicode keysym so the desktop sees the character the reader typed.
  unicode?: boolean;
}

/**
 * Returns the X keysym a browser key name names, or null when the desktop has
 * no use for the key.
 *
 * A printable ASCII character is its code point. A named key is its fixed
 * keysym. A non-ASCII character is its Unicode keysym, which only a key press
 * with modifiers uses; text without modifiers travels as text instead.
 */
export function keysymFor(key: string, options: KeysymOptions = {}): number | null {
  const named = KEYSYMS[key];
  if (named !== undefined) return named;
  const code = key.codePointAt(0);
  if (code === undefined) return null;
  if (key.length !== (code > 0xffff ? 2 : 1)) return null;
  if (code >= 0x20 && code <= 0x7e) return code;
  if (code >= 0xd800 && code <= 0xdfff) return null;
  if (code > 0x7e && options.unicode !== false) return 0x01000000 | code;
  return null;
}

// A wheel notch, in pixels: a browser reports pixels, lines, or pages, and the
// desktop turns one notch into one wheel button.
const WHEEL_STEP = 40;
const WHEEL_LINE = 19;
const WHEEL_PAGE = 100;

// How far a held touch must move before it is a drag rather than a tap. A tap
// sends its press and release together, so starting a pinch never clicks the
// desktop on the way in.
const TOUCH_SLOP = 6;

/** Returns the X button a browser pointer button names. */
function buttonFor(button: number): number | null {
  switch (button) {
    case 0:
      return 1;
    case 1:
      return 2;
    case 2:
      return 3;
    default:
      return null;
  }
}

/** Returns a clamped display point, or null while the display size is unknown. */
function displayPoint(
  canvas: HTMLCanvasElement,
  clientX: number,
  clientY: number,
  size: DisplaySize | null,
): { x: number; y: number } | null {
  if (!size || size.width <= 0 || size.height <= 0) return null;
  const rect = canvas.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return null;
  const x = Math.floor(((clientX - rect.left) / rect.width) * size.width);
  const y = Math.floor(((clientY - rect.top) / rect.height) * size.height);
  return {
    x: Math.min(Math.max(x, 0), size.width - 1),
    y: Math.min(Math.max(y, 0), size.height - 1),
  };
}

/** One finger on the picture, in client coordinates. */
interface Touch {
  id: number;
  startX: number;
  startY: number;
  x: number;
  y: number;
}

/** What one wheel event asks the local zoom to do. */
function zoomFactorFor(event: WheelEvent): number {
  const pixels =
    event.deltaY * (event.deltaMode === 1 ? WHEEL_LINE : event.deltaMode === 2 ? 100 : 1);
  const factor = Math.exp(-pixels * 0.0015);
  return Math.min(Math.max(factor, 0.5), 2);
}

// Adds one wheel delta to a residual, dropping the opposite direction's
// remainder first: a trackpad gesture that turns around starts from the new
// direction rather than spending the old remainder.
function accumulateWheel(total: number, delta: number): number {
  if (delta === 0) return total;
  if (total !== 0 && Math.sign(total) !== Math.sign(delta)) return delta;
  return total + delta;
}

// Turns one axis's accumulated wheel distance into whole notches and the
// remainder that waits for the next event.
function wheelSteps(total: number, delta: number): { total: number; steps: number } {
  if (delta === 0) return { total, steps: 0 };
  const next = accumulateWheel(total, delta);
  const steps = Math.trunc(next / WHEEL_STEP);
  return { total: next - steps * WHEEL_STEP, steps };
}

/**
 * Attaches the mouse, touch, and wheel to one screen's canvas.
 *
 * `send` is called with each event the desktop should see, and only while
 * `controlled` says this viewer holds the screen. The returned attachment
 * detaches every listener or flushes the latest coalesced pointer position.
 */
export function attachInput(
  canvas: HTMLCanvasElement,
  send: (event: ControlEvent) => void,
  options: InputOptions,
): InputAttachment {
  // The pointer buttons this adapter pressed, by the pointer that pressed
  // them, so a canceled pointer releases its own buttons and a screen given
  // back releases every pointer's.
  const pointers = new Map<number, Set<number>>();
  // Wheel distances shorter than a notch wait for the next event, so a
  // high-resolution trackpad does not flood the desktop with single turns.
  let wheelY = 0;
  let wheelX = 0;
  // The touches on the picture, and the one that may still become a tap or a
  // drag. A second touch turns both into the local pinch instead.
  const touches = new Map<number, Touch>();
  let single: { id: number; sent: boolean } | null = null;
  // The local two-finger gesture in flight: the distance and centre the next
  // move is measured against.
  let pinch: { distance: number; centerX: number; centerY: number } | null = null;
  // A mouse drag that pans a watched picture.
  let panning: { x: number; y: number } | null = null;
  // The controlled mouse position waiting for the next animation frame, and
  // the frame handle that will send it. A pointer that moves faster than the
  // picture only owes the desktop its newest position.
  let pendingPointer: { x: number; y: number } | null = null;
  let pointerFrame: number | null = null;
  let detached = false;

  const pointAt = (clientX: number, clientY: number) =>
    displayPoint(canvas, clientX, clientY, options.displaySize());
  const point = (event: { clientX: number; clientY: number }) =>
    pointAt(event.clientX, event.clientY);

  function capture(pointerId: number) {
    if (typeof canvas.setPointerCapture !== "function") return;
    try {
      canvas.setPointerCapture(pointerId);
    } catch {
      // The pointer is already gone; the browser sends its release itself.
    }
  }

  function cancelPointerFrame() {
    if (pointerFrame === null) return;
    if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(pointerFrame);
    pointerFrame = null;
  }

  function dropPendingPointer() {
    cancelPointerFrame();
    pendingPointer = null;
  }

  // Sends the newest waiting position at once. Clearing the waiting state
  // before calling `send` keeps a panel wrapper that flushes first reentrant-
  // safe.
  function flushPointer() {
    cancelPointerFrame();
    const at = pendingPointer;
    pendingPointer = null;
    if (!at || detached) return;
    if (!options.controlled()) return;
    send({ kind: "pointer", x: at.x, y: at.y });
  }

  function schedulePointer(at: { x: number; y: number }) {
    if (detached) return;
    pendingPointer = at;
    if (typeof requestAnimationFrame !== "function") {
      flushPointer();
      return;
    }
    if (pointerFrame !== null) return;
    pointerFrame = requestAnimationFrame(() => {
      pointerFrame = null;
      flushPointer();
    });
  }

  // Releases every button this adapter pressed and forgets them, so the
  // desktop never keeps a button down after the viewer lets go, loses the
  // page, or leaves the panel. Nothing is sent while the viewer does not hold
  // the screen: the Space drops it, and the Computer releases what it injected
  // when control ends.
  function releaseAll() {
    const buttons = [...pointers.values()].flatMap((held) => [...held]);
    // A touch drag the adapter started owes the desktop its release too.
    const touchDown = single?.sent === true ? touches.get(single.id) : undefined;
    pointers.clear();
    touches.clear();
    single = null;
    pinch = null;
    panning = null;
    wheelY = 0;
    wheelX = 0;
    dropPendingPointer();
    // Teardown runs from an effect callback as well as from events; the
    // control state is read once here rather than tracked.
    if (!untrack(options.controlled)) return;
    if (touchDown) sendButton(touchDown, false);
    for (const button of buttons) send({ kind: "button", button, pressed: false });
  }

  // One button press or release at a touch's own last point.
  function sendButton(touch: Touch, pressed: boolean) {
    const at = pointAt(touch.x, touch.y);
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
    send({ kind: "button", button: 1, pressed });
  }

  function startPinch() {
    const [first, second] = [...touches.values()];
    if (!first || !second) {
      pinch = null;
      return;
    }
    pinch = {
      distance: Math.hypot(second.x - first.x, second.y - first.y),
      centerX: (first.x + second.x) / 2,
      centerY: (first.y + second.y) / 2,
    };
    single = null;
    panning = null;
  }

  function onTouchDown(event: PointerEvent) {
    event.preventDefault();
    flushPointer();
    capture(event.pointerId);
    touches.set(event.pointerId, {
      id: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      x: event.clientX,
      y: event.clientY,
    });
    if (touches.size === 1) {
      if (options.controlled()) {
        // The press waits here: a second finger turns this into a pinch, and
        // a pinch must not click the desktop on its way in. A finger does not
        // ask for the hidden text field, or every touch would open a keyboard.
        single = { id: event.pointerId, sent: false };
      } else {
        // Watching: one finger moves the picture instead of the desktop.
        panning = { x: event.clientX, y: event.clientY };
      }
      return;
    }
    if (touches.size === 2) {
      if (single?.sent) {
        const held = touches.get(single.id);
        if (held) sendButton(held, false);
      }
      startPinch();
    }
  }

  function onTouchMove(event: PointerEvent) {
    const touch = touches.get(event.pointerId);
    if (!touch) return;
    const dx = event.clientX - touch.x;
    const dy = event.clientY - touch.y;
    touch.x = event.clientX;
    touch.y = event.clientY;

    if (touches.size >= 2 && pinch) {
      const [first, second] = [...touches.values()];
      if (!first || !second) return;
      const distance = Math.hypot(second.x - first.x, second.y - first.y);
      const centerX = (first.x + second.x) / 2;
      const centerY = (first.y + second.y) / 2;
      if (pinch.distance > 0 && distance > 0) {
        options.view?.zoomAt(distance / pinch.distance, centerX, centerY);
      }
      options.view?.panBy(centerX - pinch.centerX, centerY - pinch.centerY);
      pinch = { distance, centerX, centerY };
      return;
    }

    if (!options.controlled()) {
      if (panning) {
        options.view?.panBy(dx, dy);
        panning = { x: event.clientX, y: event.clientY };
      }
      return;
    }

    if (!single || single.id !== event.pointerId) return;
    const moved = Math.hypot(touch.x - touch.startX, touch.y - touch.startY);
    if (!single.sent) {
      if (moved <= TOUCH_SLOP) return;
      single.sent = true;
      const start = displayPoint(canvas, touch.startX, touch.startY, options.displaySize());
      if (start) send({ kind: "pointer", x: start.x, y: start.y });
      send({ kind: "button", button: 1, pressed: true });
    }
    const at = pointAt(touch.x, touch.y);
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
  }

  function onTouchUp(event: PointerEvent) {
    const touch = touches.get(event.pointerId);
    if (!touch) return;
    flushPointer();
    touch.x = event.clientX;
    touch.y = event.clientY;

    // One finger of a pinch lifted: the other keeps panning a watched picture,
    // and a controlled one starts fresh on the next touch.
    if (pinch && touches.size === 2) {
      touches.delete(event.pointerId);
      const remaining = [...touches.values()][0];
      pinch = null;
      single = null;
      panning = remaining ? { x: remaining.x, y: remaining.y } : null;
      return;
    }

    if (single?.id === event.pointerId) {
      if (options.controlled()) {
        if (single.sent) sendButton(touch, false);
        else {
          sendButton(touch, true);
          sendButton(touch, false);
        }
      }
      single = null;
    }
    touches.delete(event.pointerId);
    if (touches.size === 0) {
      pinch = null;
      panning = null;
    }
  }

  function onTouchCancel(event: PointerEvent) {
    const touch = touches.get(event.pointerId);
    if (single?.id === event.pointerId) {
      if (single.sent && touch) sendButton(touch, false);
      single = null;
    }
    touches.delete(event.pointerId);
    pinch = null;
    if (touches.size === 0) panning = null;
  }

  function onPointerDown(event: PointerEvent) {
    if (event.pointerType === "touch") {
      onTouchDown(event);
      return;
    }
    if (!options.controlled()) {
      // Watching: a mouse drag moves the picture, not the desktop. Capture
      // the pointer so a release outside the canvas still ends the pan.
      panning = { x: event.clientX, y: event.clientY };
      event.preventDefault();
      capture(event.pointerId);
      return;
    }
    const button = buttonFor(event.button);
    if (button === null) return;
    event.preventDefault();
    flushPointer();
    options.focusInput?.();
    // A drag that leaves the canvas still owes the desktop its release, so the
    // pointer's later events keep coming here.
    capture(event.pointerId);
    const held = pointers.get(event.pointerId) ?? new Set<number>();
    pointers.set(event.pointerId, held);
    held.add(button);
    const at = point(event);
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
    send({ kind: "button", button, pressed: true });
  }

  function onPointerUp(event: PointerEvent) {
    if (event.pointerType === "touch") {
      onTouchUp(event);
      return;
    }
    panning = null;
    const button = buttonFor(event.button);
    if (button === null) return;
    // The release is the browser's own even after control ended, so the
    // adapter forgets the button either way; only a viewer that holds the
    // screen sends it.
    const held = pointers.get(event.pointerId);
    held?.delete(button);
    if (held?.size === 0) pointers.delete(event.pointerId);
    flushPointer();
    if (!options.controlled()) return;
    event.preventDefault();
    const at = point(event);
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
    send({ kind: "button", button, pressed: false });
  }

  // The pointer ended without a release — the browser took it, the page hid,
  // or the canvas went away. Every button that pointer held goes up.
  function onPointerCancel(event: PointerEvent) {
    if (event.pointerType === "touch") {
      onTouchCancel(event);
      return;
    }
    panning = null;
    dropPendingPointer();
    const held = pointers.get(event.pointerId);
    pointers.delete(event.pointerId);
    if (held === undefined) return;
    if (!options.controlled()) return;
    for (const button of held) send({ kind: "button", button, pressed: false });
  }

  function onPointerMove(event: PointerEvent) {
    if (event.pointerType === "touch") {
      onTouchMove(event);
      return;
    }
    if (!options.controlled()) {
      if (panning) {
        const dx = event.clientX - panning.x;
        const dy = event.clientY - panning.y;
        panning = { x: event.clientX, y: event.clientY };
        options.view?.panBy(dx, dy);
      }
      return;
    }
    const at = point(event);
    if (at) schedulePointer(at);
  }

  function onWheel(event: WheelEvent) {
    const local =
      options.view !== undefined && (!options.controlled() || event.ctrlKey || event.metaKey);
    if (local) {
      // A watched picture zooms under the pointer; a controlled one keeps the
      // plain wheel for the desktop's own scrolling.
      event.preventDefault();
      options.view?.zoomAt(zoomFactorFor(event), event.clientX, event.clientY);
      return;
    }
    if (!options.controlled()) return;
    event.preventDefault();
    flushPointer();
    const at = point(event);
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
    const scale = event.deltaMode === 1 ? WHEEL_LINE : event.deltaMode === 2 ? WHEEL_PAGE : 1;
    const horizontal = options.wheelX?.() === true;
    const y = wheelSteps(wheelY, event.deltaY * scale);
    wheelY = y.total;
    if (!horizontal) wheelX = 0;
    const x = horizontal ? wheelSteps(wheelX, event.deltaX * scale) : { total: 0, steps: 0 };
    if (horizontal) wheelX = x.total;
    if (x.steps !== 0) {
      send({ kind: "wheel", delta: y.steps, dx: x.steps });
      return;
    }
    if (y.steps !== 0) send({ kind: "wheel", delta: y.steps });
  }

  // A watched picture answers a double click with the closer look. A
  // controlled one keeps both clicks for the desktop.
  function onDoubleClick(event: MouseEvent) {
    if (options.controlled()) return;
    event.preventDefault();
    options.view?.toggleZoom(event.clientX, event.clientY);
  }

  // A controlled desktop owns the right-click; the panel's own menus must not
  // open over the picture.
  function onContextMenu(event: MouseEvent) {
    if (!options.controlled()) return;
    event.preventDefault();
  }

  function onKeyDown(event: KeyboardEvent) {
    // Typing belongs to the hidden text field while the viewer holds the
    // screen. Only a watched picture keeps the arrow keys for moving it.
    if (options.controlled()) return;
    if (!options.view || event.altKey || event.ctrlKey || event.metaKey) return;
    const step = event.shiftKey ? 120 : 40;
    switch (event.key) {
      case "ArrowLeft":
        options.view.panBy(step, 0);
        break;
      case "ArrowRight":
        options.view.panBy(-step, 0);
        break;
      case "ArrowUp":
        options.view.panBy(0, step);
        break;
      case "ArrowDown":
        options.view.panBy(0, -step);
        break;
      default:
        return;
    }
    event.preventDefault();
  }

  // The canvas lost the user's focus — a click elsewhere, a browser dialog.
  // A held button would otherwise stay down on the desktop, so every one this
  // adapter pressed is released.
  function onBlur() {
    releaseAll();
  }

  // A hidden page receives no more pointer events, so nothing would ever
  // release what is held down. A visible page starts from nothing.
  function onVisibilityChange() {
    if (document.visibilityState === "hidden") releaseAll();
    else {
      wheelY = 0;
      wheelX = 0;
    }
  }

  // A watched canvas is reachable from the keyboard, so a User who does not
  // use a mouse can move the picture with arrow keys.
  canvas.tabIndex = 0;
  canvas.addEventListener("pointerdown", onPointerDown);
  canvas.addEventListener("pointerup", onPointerUp);
  canvas.addEventListener("pointercancel", onPointerCancel);
  canvas.addEventListener("pointermove", onPointerMove);
  canvas.addEventListener("wheel", onWheel);
  canvas.addEventListener("dblclick", onDoubleClick);
  canvas.addEventListener("contextmenu", onContextMenu);
  canvas.addEventListener("keydown", onKeyDown);
  canvas.addEventListener("blur", onBlur);
  document.addEventListener("visibilitychange", onVisibilityChange);

  return {
    detach: () => {
      if (detached) return;
      detached = true;
      // Detaching is the last chance to release: the panel gives the screen
      // back right after, and a held button must not reach the Bot's next
      // action.
      releaseAll();
      canvas.removeEventListener("pointerdown", onPointerDown);
      canvas.removeEventListener("pointerup", onPointerUp);
      canvas.removeEventListener("pointercancel", onPointerCancel);
      canvas.removeEventListener("pointermove", onPointerMove);
      canvas.removeEventListener("wheel", onWheel);
      canvas.removeEventListener("dblclick", onDoubleClick);
      canvas.removeEventListener("contextmenu", onContextMenu);
      canvas.removeEventListener("keydown", onKeyDown);
      canvas.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    },
    flush: () => {
      if (detached) return;
      flushPointer();
    },
  };
}
