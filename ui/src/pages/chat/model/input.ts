import { untrack } from "solid-js";

// The keyboard and mouse a viewer sends while it holds a screen, and the
// reader's own gestures on the picture.
//
// The picture is its own connection and the desktop's own input path; this
// module turns browser events into the events the Computer injects, so the
// frame buffer client never has to expose an input API. A viewer that does not
// hold the screen sends nothing: the Space would drop it, and the page must
// not capture the keys either.
//
// Watching still has a job for this module: one finger, a mouse drag, or a
// wheel zooms and moves the picture locally. Those gestures never reach the
// desktop, and they work on a read-only Local screen too.

// One input event, as the Computer's `ControlEvent` reads it.
export type ControlEvent =
  | { kind: "pointer"; x: number; y: number }
  | { kind: "button"; button: number; pressed: boolean }
  | { kind: "wheel"; delta: number }
  | { kind: "key"; keysym: number; pressed: boolean };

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
}

// The X keysyms a browser key names. Letters, digits, and punctuation are
// their ASCII code point, as a keysym is; the named keys have fixed keysyms.
const NAMED_KEYSYMS: Record<string, number> = {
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
};

// A wheel notch, in pixels: a browser reports pixels, lines, or pages, and the
// desktop turns one notch into one wheel button.
const WHEEL_STEP = 50;
const WHEEL_LINE = 19;
const WHEEL_PAGE = 100;

// How far a held touch must move before it is a drag rather than a tap. A tap
// sends its press and release together, so starting a pinch never clicks the
// desktop on the way in.
const TOUCH_SLOP = 6;

/**
 * Returns the X keysym one key event names, or null when the desktop has no
 * use for the key.
 *
 * Only keys are sent, never text: an input method's composition arrives as
 * the keys the layout produces for it. A printable ASCII key is its code
 * point; the keys this screen knows by name are their fixed keysyms.
 */
function keysymFor(event: KeyboardEvent): number | null {
  const named = NAMED_KEYSYMS[event.key];
  if (named !== undefined) return named;
  if (event.key.length !== 1) return null;
  const code = event.key.codePointAt(0);
  if (code === undefined || code < 0x20 || code > 0x7e) return null;
  return code;
}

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

/**
 * Attaches the keyboard and mouse to one screen's canvas.
 *
 * `send` is called with each event the desktop should see, and only while
 * `controlled` says this viewer holds the screen. The returned function
 * detaches every listener.
 */
export function attachInput(
  canvas: HTMLCanvasElement,
  send: (event: ControlEvent) => void,
  options: InputOptions,
): () => void {
  // The keys this adapter pressed, by the browser's own key `code`, with the
  // keysym its keydown sent. A keyup sends exactly that keysym: the modifiers
  // may have changed since the press, so the letter "A" pressed under Shift
  // must be released as `A` even when Shift itself went up first.
  //
  // A held key is pressed once: auto-repeat belongs to the desktop.
  const keys = new Map<string, number>();
  // The pointer buttons this adapter pressed, by the pointer that pressed
  // them, so a canceled pointer releases its own buttons and a screen given
  // back releases every pointer's.
  const pointers = new Map<number, Set<number>>();
  // Wheel distances shorter than a notch wait for the next event, so a
  // high-resolution trackpad does not flood the desktop with single turns.
  let wheel = 0;
  // The touches on the picture, and the one that may still become a tap or a
  // drag. A second touch turns both into the local pinch instead.
  const touches = new Map<number, Touch>();
  let single: { id: number; sent: boolean } | null = null;
  // The local two-finger gesture in flight: the distance and centre the next
  // move is measured against.
  let pinch: { distance: number; centerX: number; centerY: number } | null = null;
  // A mouse drag that pans a watched picture.
  let panning: { x: number; y: number } | null = null;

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

  // Releases every key and button this adapter pressed and forgets them, so
  // the desktop never keeps a key or button down after the viewer lets go,
  // loses the page, or leaves the panel. Nothing is sent while the viewer does
  // not hold the screen: the Space drops it, and the Computer releases what it
  // injected when control ends.
  function releaseAll() {
    const keysyms = [...keys.values()];
    const buttons = [...pointers.values()].flatMap((held) => [...held]);
    // A touch drag the adapter started owes the desktop its release too.
    const touchDown = single?.sent === true ? touches.get(single.id) : undefined;
    keys.clear();
    pointers.clear();
    touches.clear();
    single = null;
    pinch = null;
    panning = null;
    wheel = 0;
    // Teardown runs from an effect callback as well as from events; the
    // control state is read once here rather than tracked.
    if (!untrack(options.controlled)) return;
    for (const keysym of keysyms) send({ kind: "key", keysym, pressed: false });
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
        // a pinch must not click the desktop on its way in.
        single = { id: event.pointerId, sent: false };
        canvas.focus({ preventScroll: true });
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
    canvas.focus({ preventScroll: true });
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
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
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
    const at = point(event);
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
    const scale = event.deltaMode === 1 ? WHEEL_LINE : event.deltaMode === 2 ? WHEEL_PAGE : 1;
    wheel += event.deltaY * scale;
    const steps = Math.trunc(wheel / WHEEL_STEP);
    if (steps === 0) return;
    wheel -= steps * WHEEL_STEP;
    send({ kind: "wheel", delta: steps });
  }

  // A watched picture answers a double click with the closer look. A
  // controlled one keeps both clicks for the desktop.
  function onDoubleClick(event: MouseEvent) {
    if (options.controlled()) return;
    event.preventDefault();
    options.view?.toggleZoom(event.clientX, event.clientY);
  }

  function onKeyDown(event: KeyboardEvent) {
    if (!options.controlled()) {
      // A watched picture answers the arrow keys, so a keyboard reader has
      // the same move a pointer drag does.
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
      return;
    }
    // An input method is composing the key into text; the desktop gets the
    // composition's keys, not the half-finished key.
    if (event.isComposing) return;
    const keysym = keysymFor(event);
    if (keysym === null) return;
    event.preventDefault();
    if (keys.has(event.code)) return;
    keys.set(event.code, keysym);
    send({ kind: "key", keysym, pressed: true });
  }

  function onKeyUp(event: KeyboardEvent) {
    if (event.isComposing) return;
    const keysym = keys.get(event.code);
    if (keysym === undefined) return;
    keys.delete(event.code);
    if (!options.controlled()) return;
    event.preventDefault();
    send({ kind: "key", keysym, pressed: false });
  }

  // The canvas lost the user's focus — a click elsewhere, a browser dialog.
  // A held key or button would otherwise stay down on the desktop, so every
  // one this adapter pressed is released.
  function onBlur() {
    releaseAll();
  }

  // A hidden page receives no more key or pointer events, so nothing would
  // ever release what is held down. A visible page starts from nothing.
  function onVisibilityChange() {
    if (document.visibilityState === "hidden") releaseAll();
    else wheel = 0;
  }

  // A controlled canvas is reachable from the keyboard, so a User who does not
  // use a mouse can take the screen and type on it.
  canvas.tabIndex = 0;
  canvas.addEventListener("pointerdown", onPointerDown);
  canvas.addEventListener("pointerup", onPointerUp);
  canvas.addEventListener("pointercancel", onPointerCancel);
  canvas.addEventListener("pointermove", onPointerMove);
  canvas.addEventListener("wheel", onWheel);
  canvas.addEventListener("dblclick", onDoubleClick);
  canvas.addEventListener("keydown", onKeyDown);
  canvas.addEventListener("keyup", onKeyUp);
  canvas.addEventListener("blur", onBlur);
  document.addEventListener("visibilitychange", onVisibilityChange);

  return () => {
    // Detaching is the last chance to release: the panel gives the screen back
    // right after, and a held modifier must not reach the Bot's next action.
    releaseAll();
    canvas.removeEventListener("pointerdown", onPointerDown);
    canvas.removeEventListener("pointerup", onPointerUp);
    canvas.removeEventListener("pointercancel", onPointerCancel);
    canvas.removeEventListener("pointermove", onPointerMove);
    canvas.removeEventListener("wheel", onWheel);
    canvas.removeEventListener("dblclick", onDoubleClick);
    canvas.removeEventListener("keydown", onKeyDown);
    canvas.removeEventListener("keyup", onKeyUp);
    canvas.removeEventListener("blur", onBlur);
    document.removeEventListener("visibilitychange", onVisibilityChange);
  };
}
