import { untrack } from "solid-js";

import {
  acceleratePointer,
  DOUBLE_TAP_MS,
  LONG_PRESS_ARM_MS,
  LONG_PRESS_MS,
  longPressProgress,
  PINCH_CHANGE,
  POINTER_FRAME_MS,
  TOUCH_SLOP,
  type TouchMode,
  TWO_FINGER_TAP_MS,
  TWO_FINGER_TAP_SLOP,
} from "./trackpad";

export type { TouchMode } from "./trackpad";

// The mouse, pen, touch, and wheel gestures a viewer sends while it holds a screen,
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
//
// A controlled touch has two modes. Direct touch acts under the finger: a tap
// clicks, a drag holds the left button, a long press right-clicks, and a
// scrolling mode turns a drag into wheel turns. Trackpad mode keeps a virtual
// cursor in display pixels: one finger moves it relatively with acceleration,
// a tap clicks at it, a quick second touch drags, two fingers scroll unless
// they pinch, and a short two-finger tap right-clicks.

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
  // Steps the zoom in or out around the frame, as the toolbar buttons do.
  zoomStep?(direction: -1 | 1): void;
  // Toggles between Fit and 100%, as the toolbar's zoom capsule does.
  toggleFitHundred?(): void;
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
  // How a controlled touch drives the desktop: directly at the finger, or
  // through a virtual cursor. Read for each gesture; a change mid-gesture
  // cancels the active touch gesture instead of leaking its clicks or wheels.
  touchMode?: () => TouchMode;
  // Direct touch's scrolling mode: one-finger drags send wheel turns instead of
  // moving the desktop pointer. Read live; toggling it mid-gesture cancels the
  // active direct-touch drag or scroll.
  scrollMode?: () => boolean;
  // Trackpad mode's virtual cursor, in display pixels. Called as the cursor
  // appears and moves, and with null when the cursor is gone (left trackpad,
  // lost control, blur, detach).
  onCursor?: (point: { x: number; y: number } | null) => void;
  // Trackpad mode: a single finger is moving or dragging the virtual cursor.
  // Called with true whenever that movement drives the cursor, and with false
  // when the finger lifts or is cancelled, a second finger takes over, the
  // gesture is aborted, or the control or mode changes. The panel runs edge
  // auto-pan only while this is true.
  onCursorMotion?: (active: boolean) => void;
  // Trackpad mode's starting point in display pixels for a new cursor. The
  // panel returns the visible viewport's center so entering the trackpad on a
  // zoomed picture starts where the reader is looking. A missing answer keeps
  // the display's center.
  cursorStart?: () => { x: number; y: number } | null;
  // Direct touch's long press: the progress ring from arm to completion, in
  // display pixels. Called with null when the press ends or is cancelled.
  onLongPress?: (state: { progress: number; x: number; y: number } | null) => void;
  // Touch and trackpad click feedback, in display pixels. Mouse clicks keep
  // their own path and do not call this.
  onRipple?: (state: { kind: "left" | "right"; x: number; y: number }) => void;
  // A local picture pan's release velocity, in CSS pixels per millisecond, in
  // the direction the picture moves (the panBy translation). The panel starts
  // its inertia from this; an ended pan with no movement reports zero.
  onPanEnd?: (velocity: { x: number; y: number }) => void;
}

// What the panel holds to stop or synchronize this adapter.
export interface InputAttachment {
  // Releases every button and stops listening.
  detach(): void;
  // Sends the latest pointer position still waiting for its animation frame.
  // Also reconciles the touch mode and control state, so call it after the
  // panel changes either one and nothing else is due to arrive.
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
  // Whether a non-ASCII character may become a keysym. A text path passes
  // false so only named and ASCII keys are key events and everything else is
  // text; a modified key keeps the default so the desktop sees the character
  // the reader typed.
  unicode?: boolean;
}

/**
 * Returns the X keysym a browser key name names, or null when the desktop has
 * no use for the key.
 *
 * A printable ASCII character is its code point. A named key is its fixed
 * keysym. A Latin-1 character uses its own X keysym, and a higher character
 * its Unicode keysym; both are only for a key press with modifiers, because
 * text without modifiers travels as text instead. C1 controls and DEL have no
 * keysym. Passing `unicode: false` keeps only named and ASCII keys.
 */
export function keysymFor(key: string, options: KeysymOptions = {}): number | null {
  const named = KEYSYMS[key];
  if (named !== undefined) return named;
  const code = key.codePointAt(0);
  if (code === undefined) return null;
  if (key.length !== (code > 0xffff ? 2 : 1)) return null;
  if (code >= 0x20 && code <= 0x7e) return code;
  // C1 controls and DEL have no key; they are not text either.
  if (code >= 0x7f && code <= 0x9f) return null;
  if (code >= 0xd800 && code <= 0xdfff) return null;
  if (options.unicode === false) return null;
  // Latin-1 characters use their own X keysym; higher characters use the
  // Unicode keysym range.
  if (code >= 0xa0 && code <= 0xff) return code;
  if (code > 0xff) return 0x01000000 | code;
  return null;
}

// A wheel notch, in pixels: a browser reports pixels, lines, or pages, and the
// desktop turns one notch into one wheel button.
const WHEEL_STEP = 40;
const WHEEL_LINE = 19;
const WHEEL_PAGE = 100;

// How often the long-press ring redraws once it is armed.
const PROGRESS_INTERVAL_MS = 16;

// A released pan's velocity is only trustworthy while its last move is this
// recent; holding still before lifting must not fling the picture.
const PAN_STALE_MS = 120;
// The release velocity averages the last ~80ms of a pan's samples.
const PAN_VELOCITY_WINDOW_MS = 80;
// A frame interval longer than this is treated as jank, not as a slower
// screen; the pointer acceleration stays bounded.
const MAX_CURSOR_FRAME_MS = 50;
// A shorter interval than this is two callbacks of one frame, not a faster
// screen; the acceleration keeps its 60Hz calibration.
const MIN_CURSOR_FRAME_MS = 4;
// Two watched taps this close together and near the same point toggle the
// picture zoom, as a double click does with a mouse.
const WATCH_DOUBLE_TAP_SLOP = 24;
// A touch double tap also makes the browser synthesize a mouse dblclick right
// after its pointerup. The synthesized copy arrives close to the double tap
// that already toggled the zoom, and a real mouse press clears the guard.
const TOUCH_SYNTHETIC_DBLCLICK_MS = 800;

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
  startedAt: number;
  x: number;
  y: number;
  // A finger left over after a two-finger gesture: it neither moves the cursor
  // nor clicks until it lifts.
  inert: boolean;
}

// One finger that may still become a tap, a drag, a long press, a scroll, or
// a trackpad tap-and-drag. The fields the other mode owns stay idle.
interface SingleState {
  id: number;
  mode: TouchMode;
  // A pen press is always direct, even while the touch mode is trackpad.
  pen: boolean;
  startX: number;
  startY: number;
  startedAt: number;
  // A left button press this gesture is holding for a drag.
  sent: boolean;
  // Direct touch: the long press already delivered its right click.
  longPressed: boolean;
  // Direct touch: the drag turned into wheel scrolling.
  scrolling: boolean;
  // Trackpad: a second touch close after the previous tap, so it may become
  // the second click or start a tap-and-drag.
  secondTap: boolean;
  // Trackpad: the first touch has left the tap slop and now drives the
  // virtual cursor; movement below the slop waits in pendingDx/pendingDy.
  cursorDriven: boolean;
  // Movement waiting for a drag to start: direct scroll pixels, or a trackpad
  // second touch's movement before its cursor starts following it.
  pendingDx: number;
  pendingDy: number;
  armTimer: ReturnType<typeof setTimeout> | null;
  progressTimer: ReturnType<typeof setInterval> | null;
  completeTimer: ReturnType<typeof setTimeout> | null;
  holdTimer: ReturnType<typeof setTimeout> | null;
}

// The immediate local pinch of watching or direct touch.
interface PinchState {
  distance: number;
  centerX: number;
  centerY: number;
}

// The delayed two-finger gesture of trackpad mode: a short tap is a right
// click, a distance change of PINCH_CHANGE is a local pinch, and movement past
// TWO_FINGER_TAP_SLOP is a two-finger wheel.
interface TwoFingerState {
  startedAt: number;
  startDistance: number;
  startCenterX: number;
  startCenterY: number;
  lastDistance: number;
  lastCenterX: number;
  lastCenterY: number;
  mode: "pending" | "scroll" | "pinch";
}

// The velocity sample of a local picture pan. Positions and times are client
// CSS pixels and event timestamps (milliseconds).
interface PanMotion {
  samples: { x: number; y: number; t: number }[];
  vx: number;
  vy: number;
  panned: boolean;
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
  // The touches on the picture, and the one that may still become a tap, a
  // drag, a long press, or a trackpad gesture. A second touch turns a single
  // touch into a local pinch or a two-finger gesture.
  const touches = new Map<number, Touch>();
  let single: SingleState | null = null;
  // The local two-finger gesture in flight: the distance and centre the next
  // move is measured against.
  let pinch: PinchState | null = null;
  let twoFinger: TwoFingerState | null = null;
  // Trackpad mode: when the previous tap landed, so a quick second touch can
  // double click or start a tap-and-drag.
  let lastTapAt: number | null = null;
  // Watching: the previous short one-finger tap, so a second one can toggle
  // the picture zoom.
  let lastWatchTap: { x: number; y: number; at: number } | null = null;
  // When the adapter's own touch/pen double tap toggled the zoom, so the
  // browser's synthesized dblclick for the same taps is not counted twice.
  let lastSyntheticDblclickAt: number | null = null;
  // A mouse drag or one-finger touch pan that pans a watched picture.
  let panning: { x: number; y: number; source: "mouse" | "touch" } | null = null;
  // The controlled mouse position waiting for the next animation frame, and
  // the frame handle that will send it. A pointer that moves faster than the
  // picture only owes the desktop its newest position.
  let pendingPointer: { x: number; y: number } | null = null;
  let pointerFrame: number | null = null;
  // Trackpad mode's virtual cursor, in floating display pixels, plus the
  // integer point last shown and last sent as a pointer so a clamped edge does
  // not spam frames. Pending movement accumulates client CSS pixels until the
  // next frame.
  let cursor: { x: number; y: number } | null = null;
  let cursorShown: { x: number; y: number } | null = null;
  let cursorRemote: { x: number; y: number } | null = null;
  let pendingCursor: { dx: number; dy: number } | null = null;
  let cursorFrame: number | null = null;
  // The time of the last animation frame that applied cursor movement, for
  // the 120Hz-aware acceleration. A frame's own timestamp is used so tests and
  // real frames agree; a synchronous flush clears it.
  let lastCursorFrameAt: number | null = null;
  // Whether a single trackpad finger is currently driving the cursor, so the
  // panel's edge auto-pan can start on true and stop on false.
  let cursorMotionActive = false;
  // Whether a long-press ring is on screen, so the panel is told to clear it.
  let longPressShown = false;
  // The last local pan's motion sample, for its release velocity.
  let panMotion: PanMotion | null = null;
  // The mode and control values seen last, so a change mid-gesture cancels
  // what belongs to the old one.
  let lastControlled: boolean | null = null;
  let lastMode: TouchMode | null = null;
  let lastScrollMode: boolean | null = null;
  // True while releaseAll clears state and sends its releases, so the panel's
  // send wrapper flushing this adapter does not immediately recreate the
  // cursor or treat a cleared gesture as a live one.
  let resetting = false;
  let detached = false;

  const now = () => Date.now();
  const pointAt = (clientX: number, clientY: number) =>
    displayPoint(canvas, clientX, clientY, options.displaySize());
  const point = (event: { clientX: number; clientY: number }) =>
    pointAt(event.clientX, event.clientY);
  const readMode = (): TouchMode => options.touchMode?.() ?? "direct";
  const readScroll = (): boolean => options.scrollMode?.() === true;
  // A pen behaves like direct touch: it taps and drags under its tip and never
  // asks the hidden field for a soft keyboard.
  const isTouchLike = (event: PointerEvent): boolean =>
    event.pointerType === "touch" || event.pointerType === "pen";
  const modeFor = (event: PointerEvent): TouchMode =>
    event.pointerType === "pen" ? "direct" : readMode();
  const activeTouches = (): Touch[] => [...touches.values()].filter((touch) => !touch.inert);

  function startCursorMotion() {
    cursorMotionActive = true;
    options.onCursorMotion?.(true);
  }

  function endCursorMotion() {
    if (!cursorMotionActive) return;
    cursorMotionActive = false;
    options.onCursorMotion?.(false);
  }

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

  // ---- Trackpad cursor -----------------------------------------------------

  function cancelCursorFrame() {
    if (cursorFrame === null) return;
    if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(cursorFrame);
    cursorFrame = null;
  }

  function dropPendingCursor() {
    cancelCursorFrame();
    pendingCursor = null;
  }

  function clampCursor(x: number, y: number, size: DisplaySize): { x: number; y: number } {
    const maxX = Math.max(0, size.width - 1);
    const maxY = Math.max(0, size.height - 1);
    return {
      x: Math.min(Math.max(x, 0), maxX),
      y: Math.min(Math.max(y, 0), maxY),
    };
  }

  function cursorPoint(): { x: number; y: number } | null {
    const size = options.displaySize();
    if (!cursor || !size || size.width <= 0 || size.height <= 0) return null;
    const clamped = clampCursor(cursor.x, cursor.y, size);
    return { x: Math.floor(clamped.x), y: Math.floor(clamped.y) };
  }

  function showCursor(point: { x: number; y: number } | null) {
    if (point === null) {
      if (cursorShown === null && cursor === null && cursorRemote === null) return;
      cursorShown = null;
      cursorRemote = null;
      options.onCursor?.(null);
      return;
    }
    if (cursorShown?.x === point.x && cursorShown.y === point.y) return;
    cursorShown = point;
    options.onCursor?.(point);
  }

  // Makes sure the cursor exists, starting where the panel asks (the visible
  // viewport's centre) or the display's centre, and clamping it when the
  // display resized. Returns its integer point.
  function ensureCursor(): { x: number; y: number } | null {
    const size = options.displaySize();
    if (!size || size.width <= 0 || size.height <= 0) return null;
    if (!cursor) {
      const start = options.cursorStart?.() ?? null;
      if (start && Number.isFinite(start.x) && Number.isFinite(start.y)) {
        cursor = clampCursor(start.x, start.y, size);
      } else {
        cursor = { x: Math.floor(size.width / 2), y: Math.floor(size.height / 2) };
      }
    } else {
      cursor = clampCursor(cursor.x, cursor.y, size);
    }
    const point = cursorPoint();
    if (point) showCursor(point);
    return point;
  }

  // Applies the finger movement accumulated since the last frame to the
  // virtual cursor. The client delta is converted to display pixels through
  // the canvas's rendered size before the acceleration curve.
  function flushCursor(timeStamp?: number) {
    cancelCursorFrame();
    const delta = pendingCursor;
    pendingCursor = null;
    if (!delta || detached) return;
    if (!untrack(options.controlled) || readMode() !== "trackpad") return;
    const size = options.displaySize();
    if (!size || size.width <= 0 || size.height <= 0) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    // A frame timestamp measures the interval since the previous cursor
    // frame; a synchronous flush has no interval to report and keeps the 60Hz
    // calibration.
    let dtMs = POINTER_FRAME_MS;
    if (typeof timeStamp === "number" && Number.isFinite(timeStamp)) {
      if (lastCursorFrameAt !== null) {
        const elapsed = timeStamp - lastCursorFrameAt;
        if (elapsed >= MIN_CURSOR_FRAME_MS) {
          dtMs = Math.min(elapsed, MAX_CURSOR_FRAME_MS);
        }
      }
      lastCursorFrameAt = timeStamp;
    } else {
      lastCursorFrameAt = null;
    }
    const moved = acceleratePointer(
      delta.dx * (size.width / rect.width),
      delta.dy * (size.height / rect.height),
      dtMs,
    );
    if (!cursor && !ensureCursor()) return;
    if (!cursor) return;
    const currentSize = options.displaySize();
    if (!currentSize || currentSize.width <= 0 || currentSize.height <= 0) return;
    cursor = clampCursor(cursor.x + moved.x, cursor.y + moved.y, currentSize);
    const at = cursorPoint();
    if (!at) return;
    showCursor(at);
    if (cursorRemote?.x === at.x && cursorRemote.y === at.y) return;
    cursorRemote = at;
    send({ kind: "pointer", x: at.x, y: at.y });
  }

  function scheduleCursorMove(dx: number, dy: number) {
    if (detached || (dx === 0 && dy === 0)) return;
    if (!pendingCursor) pendingCursor = { dx: 0, dy: 0 };
    pendingCursor.dx += dx;
    pendingCursor.dy += dy;
    if (typeof requestAnimationFrame !== "function") {
      flushCursor();
      return;
    }
    if (cursorFrame !== null) return;
    cursorFrame = requestAnimationFrame((timeStamp) => {
      cursorFrame = null;
      flushCursor(timeStamp);
    });
  }

  // ---- Wire helpers --------------------------------------------------------

  function sendPointButton(at: { x: number; y: number } | null, button: number, pressed: boolean) {
    if (at) send({ kind: "pointer", x: at.x, y: at.y });
    send({ kind: "button", button, pressed });
  }

  // One button press or release at a touch's own last point.
  function sendButton(touch: Touch, button: number, pressed: boolean) {
    sendPointButton(pointAt(touch.x, touch.y), button, pressed);
  }

  // A click at a touch: the pointer and press/release pairs a tap has always
  // sent, plus the panel's click feedback.
  function touchClick(touch: Touch, button: 1 | 3) {
    const at = pointAt(touch.x, touch.y);
    sendPointButton(at, button, true);
    sendPointButton(at, button, false);
    if (at) {
      options.onRipple?.({ kind: button === 3 ? "right" : "left", x: at.x, y: at.y });
    }
  }

  // A click at the virtual cursor. The pending cursor movement is applied
  // first so the click lands where the cursor is shown.
  function cursorClick(button: 1 | 3) {
    if (!ensureCursor()) return;
    flushCursor();
    const at = cursorPoint();
    if (!at) return;
    send({ kind: "pointer", x: at.x, y: at.y });
    cursorRemote = at;
    send({ kind: "button", button, pressed: true });
    send({ kind: "pointer", x: at.x, y: at.y });
    send({ kind: "button", button, pressed: false });
    options.onRipple?.({ kind: button === 3 ? "right" : "left", x: at.x, y: at.y });
  }

  // One wheel turn from pixel deltas, shared by the wheel, direct scrolling,
  // and two-finger scrolling. A Space without horizontal wheel support gets no
  // horizontal residual; each axis resets when its direction turns around.
  function wheelPixels(deltaX: number, deltaY: number) {
    if (deltaX === 0 && deltaY === 0) return;
    const horizontal = options.wheelX?.() === true;
    const y = wheelSteps(wheelY, deltaY);
    wheelY = y.total;
    if (!horizontal) wheelX = 0;
    const x = horizontal ? wheelSteps(wheelX, deltaX) : { total: 0, steps: 0 };
    if (horizontal) wheelX = x.total;
    if (x.steps !== 0) {
      send({ kind: "wheel", delta: y.steps, dx: x.steps });
      return;
    }
    if (y.steps !== 0) send({ kind: "wheel", delta: y.steps });
  }

  // ---- Local pan velocity --------------------------------------------------

  function finitePanVelocity(vx: number, vy: number): { x: number; y: number } {
    if (!Number.isFinite(vx) || !Number.isFinite(vy)) return { x: 0, y: 0 };
    return { x: vx, y: vy };
  }

  function beginPanMotion(x: number, y: number, timeStamp: number) {
    panMotion = { samples: [{ x, y, t: timeStamp }], vx: 0, vy: 0, panned: false };
  }

  function movePanMotion(x: number, y: number, timeStamp: number, panned: boolean) {
    if (!panMotion) {
      panMotion = { samples: [{ x, y, t: timeStamp }], vx: 0, vy: 0, panned };
      return;
    }
    const motion = panMotion;
    if (Number.isFinite(timeStamp)) {
      motion.samples.push({ x, y, t: timeStamp });
      while (
        motion.samples.length > 1 &&
        timeStamp - (motion.samples[0]?.t ?? timeStamp) > PAN_VELOCITY_WINDOW_MS
      ) {
        motion.samples.shift();
      }
      const oldest = motion.samples[0];
      const newest = motion.samples[motion.samples.length - 1];
      if (oldest && newest) {
        const dt = newest.t - oldest.t;
        if (dt > 0) {
          const v = finitePanVelocity((newest.x - oldest.x) / dt, (newest.y - oldest.y) / dt);
          motion.vx = v.x;
          motion.vy = v.y;
        } else {
          motion.vx = 0;
          motion.vy = 0;
        }
      }
    }
    if (panned) motion.panned = true;
  }

  // Keeps the current velocity but moves the sample to a new finger, so a
  // pinch's remaining finger does not record a jump from the old centre.
  function rebasePanMotion(x: number, y: number, timeStamp: number) {
    if (!panMotion) return;
    panMotion.samples = [{ x, y, t: timeStamp }];
  }

  // Ends a local pan and reports its velocity. A pan that never moved reports
  // nothing; a pan that ended after holding still reports zero.
  function finishPan(timeStamp: number) {
    const motion = panMotion;
    panMotion = null;
    if (!motion?.panned) return;
    const newest = motion.samples[motion.samples.length - 1];
    const age =
      newest && Number.isFinite(timeStamp) && Number.isFinite(newest.t)
        ? timeStamp - newest.t
        : Number.POSITIVE_INFINITY;
    const velocity =
      age >= 0 && age <= PAN_STALE_MS ? finitePanVelocity(motion.vx, motion.vy) : { x: 0, y: 0 };
    options.onPanEnd?.(velocity);
  }

  function cancelPanMotion() {
    panMotion = null;
  }

  // ---- Direct-touch long press --------------------------------------------

  function clearLongPressTimers(s: SingleState) {
    if (s.armTimer !== null) {
      clearTimeout(s.armTimer);
      s.armTimer = null;
    }
    if (s.progressTimer !== null) {
      clearInterval(s.progressTimer);
      s.progressTimer = null;
    }
    if (s.completeTimer !== null) {
      clearTimeout(s.completeTimer);
      s.completeTimer = null;
    }
  }

  function clearHoldTimer(s: SingleState) {
    if (s.holdTimer === null) return;
    clearTimeout(s.holdTimer);
    s.holdTimer = null;
  }

  function clearSingleTimers(s: SingleState) {
    clearLongPressTimers(s);
    clearHoldTimer(s);
  }

  function clearLongPressRing() {
    if (!longPressShown) return;
    longPressShown = false;
    options.onLongPress?.(null);
  }

  function isLiveDirectPress(s: SingleState): boolean {
    if (detached || single !== s || s.mode !== "direct" || s.longPressed || s.sent) return false;
    if (s.scrolling || !touches.has(s.id)) return false;
    if (!untrack(options.controlled)) return false;
    // Only a finger follows the current touch mode; a pen is always direct.
    return s.pen || untrack(readMode) === "direct";
  }

  function longPressPoint(s: SingleState): { x: number; y: number } {
    const touch = touches.get(s.id);
    if (!touch) return { x: 0, y: 0 };
    return pointAt(touch.x, touch.y) ?? pointAt(s.startX, s.startY) ?? { x: 0, y: 0 };
  }

  function reportLongPress(s: SingleState, progress: number) {
    const at = longPressPoint(s);
    longPressShown = true;
    options.onLongPress?.({ progress, x: at.x, y: at.y });
  }

  function vibrateLongPress() {
    if (typeof navigator === "undefined") return;
    const vibrate = (navigator as unknown as { vibrate?: (pattern: number) => boolean }).vibrate;
    if (typeof vibrate !== "function") return;
    try {
      vibrate.call(navigator, 12);
    } catch {
      // Vibration is optional feedback; a browser may refuse it outside a
      // user gesture.
    }
  }

  // Delivers the right click a completed long press owes. Idempotent, so a
  // lift that beats the timer still sends it once.
  function fireLongPress(s: SingleState) {
    if (s.longPressed || s.sent) return;
    clearLongPressTimers(s);
    const touch = touches.get(s.id);
    if (!touch) return;
    s.longPressed = true;
    const at = longPressPoint(s);
    longPressShown = true;
    options.onLongPress?.({ progress: 1, x: at.x, y: at.y });
    vibrateLongPress();
    touchClick(touch, 3);
  }

  function scheduleDirectLongPress(s: SingleState) {
    s.armTimer = setTimeout(() => {
      s.armTimer = null;
      if (!isLiveDirectPress(s)) return;
      reportLongPress(s, 0);
      s.progressTimer = setInterval(() => {
        if (!isLiveDirectPress(s)) {
          clearLongPressTimers(s);
          return;
        }
        const touch = touches.get(s.id);
        if (!touch) return;
        const elapsed = now() - s.startedAt;
        if (elapsed >= LONG_PRESS_MS) return;
        const moved = Math.hypot(touch.x - s.startX, touch.y - s.startY);
        if (moved >= TOUCH_SLOP) {
          clearLongPressTimers(s);
          clearLongPressRing();
          return;
        }
        reportLongPress(s, longPressProgress(elapsed, moved));
      }, PROGRESS_INTERVAL_MS);
    }, LONG_PRESS_ARM_MS);
    s.completeTimer = setTimeout(() => {
      s.completeTimer = null;
      if (!isLiveDirectPress(s)) return;
      fireLongPress(s);
    }, LONG_PRESS_MS);
  }

  // ---- Trackpad tap-and-drag ----------------------------------------------

  // A quick second touch after a tap can become a drag: the left button holds
  // while the cursor follows the finger and releases when it lifts.
  function startTapDrag(s: SingleState) {
    if (s.sent || single !== s) return;
    clearHoldTimer(s);
    if (!untrack(options.controlled) || untrack(readMode) !== "trackpad") return;
    const at = ensureCursor();
    if (!at) return;
    s.sent = true;
    s.secondTap = false;
    lastTapAt = null;
    sendPointButton(at, 1, true);
    cursorRemote = at;
    if (s.pendingDx !== 0 || s.pendingDy !== 0) {
      const dx = s.pendingDx;
      const dy = s.pendingDy;
      s.pendingDx = 0;
      s.pendingDy = 0;
      scheduleCursorMove(dx, dy);
      startCursorMotion();
    }
  }

  function scheduleTapHold(s: SingleState) {
    s.holdTimer = setTimeout(() => {
      s.holdTimer = null;
      if (detached || single !== s || s.mode !== "trackpad" || s.sent) return;
      if (!untrack(options.controlled) || untrack(readMode) !== "trackpad") return;
      startTapDrag(s);
    }, LONG_PRESS_ARM_MS);
  }

  // ---- Pinch and two-finger gestures --------------------------------------

  function startPinch(timeStamp: number) {
    const values = activeTouches();
    const [first, second] = values;
    if (!first || !second) {
      pinch = null;
      return;
    }
    const centerX = (first.x + second.x) / 2;
    const centerY = (first.y + second.y) / 2;
    pinch = {
      distance: Math.hypot(second.x - first.x, second.y - first.y),
      centerX,
      centerY,
    };
    single = null;
    panning = null;
    beginPanMotion(centerX, centerY, timeStamp);
  }

  function startTrackpadTwoFinger(timeStamp: number) {
    const [first, second] = activeTouches();
    if (!first || !second) {
      twoFinger = null;
      return;
    }
    const centerX = (first.x + second.x) / 2;
    const centerY = (first.y + second.y) / 2;
    const distance = Math.hypot(second.x - first.x, second.y - first.y);
    twoFinger = {
      startedAt: now(),
      startDistance: distance,
      startCenterX: centerX,
      startCenterY: centerY,
      lastDistance: distance,
      lastCenterX: centerX,
      lastCenterY: centerY,
      mode: "pending",
    };
    beginPanMotion(centerX, centerY, timeStamp);
  }

  // One move of the trackpad two-finger gesture: pinch first, then scroll,
  // otherwise still a possible two-finger tap.
  // A distance ratio such as 115/100 - 1 lands a hair below 0.15 in binary
  // floating point; the exact 15% boundary still means pinch.
  const PINCH_EPSILON = 1e-9;

  function moveTrackpadTwoFinger(event: PointerEvent) {
    const gesture = twoFinger;
    if (!gesture) return;
    const [first, second] = activeTouches();
    if (!first || !second) return;
    const distance = Math.hypot(second.x - first.x, second.y - first.y);
    const centerX = (first.x + second.x) / 2;
    const centerY = (first.y + second.y) / 2;
    const offsetX = centerX - gesture.startCenterX;
    const offsetY = centerY - gesture.startCenterY;

    if (gesture.mode === "pending") {
      // Keep the pan sample fresh without claiming a pan yet: only a pinch
      // pans the picture.
      movePanMotion(centerX, centerY, event.timeStamp, false);
      const change =
        gesture.startDistance > 0
          ? Math.abs(distance / gesture.startDistance - 1)
          : distance > 0
            ? 1
            : 0;
      if (change + PINCH_EPSILON >= PINCH_CHANGE) {
        gesture.mode = "pinch";
        if (gesture.startDistance > 0 && distance > 0) {
          options.view?.zoomAt(distance / gesture.startDistance, centerX, centerY);
        }
        if (offsetX !== 0 || offsetY !== 0) {
          options.view?.panBy(offsetX, offsetY);
          if (panMotion) panMotion.panned = true;
        }
        gesture.lastDistance = distance;
        gesture.lastCenterX = centerX;
        gesture.lastCenterY = centerY;
        return;
      }
      if (Math.hypot(offsetX, offsetY) > TWO_FINGER_TAP_SLOP) {
        gesture.mode = "scroll";
        // Feed the movement since the fingers landed so the slop is not lost.
        wheelPixels(-offsetX, -offsetY);
        gesture.lastDistance = distance;
        gesture.lastCenterX = centerX;
        gesture.lastCenterY = centerY;
      }
      return;
    }

    if (gesture.mode === "scroll") {
      const dx = centerX - gesture.lastCenterX;
      const dy = centerY - gesture.lastCenterY;
      gesture.lastDistance = distance;
      gesture.lastCenterX = centerX;
      gesture.lastCenterY = centerY;
      wheelPixels(-dx, -dy);
      return;
    }

    // Pinch already decided: the distance zooms around the centre, and the
    // centre moving pans the picture locally.
    if (gesture.lastDistance > 0 && distance > 0 && distance !== gesture.lastDistance) {
      options.view?.zoomAt(distance / gesture.lastDistance, centerX, centerY);
    }
    const dx = centerX - gesture.lastCenterX;
    const dy = centerY - gesture.lastCenterY;
    if (dx !== 0 || dy !== 0) {
      options.view?.panBy(dx, dy);
      if (panMotion) panMotion.panned = true;
    }
    movePanMotion(centerX, centerY, event.timeStamp, dx !== 0 || dy !== 0);
    gesture.lastDistance = distance;
    gesture.lastCenterX = centerX;
    gesture.lastCenterY = centerY;
  }

  // ---- Releasing and cancelling -------------------------------------------

  // Releases every button this adapter pressed and forgets them, so the
  // desktop never keeps a button down after the viewer lets go, loses the
  // page, or leaves the panel. Nothing is sent while the viewer does not hold
  // the screen: the Space drops it, and the Computer releases what it injected
  // when control ends.
  function releaseAll() {
    resetting = true;
    // Capture the releases before clearing the state their coordinates live
    // in.
    const releases: { at: { x: number; y: number } | null; button: number }[] = [];
    const buttons = [...pointers.values()].flatMap((held) => [...held]);
    if (single?.sent) {
      if (single.mode === "trackpad") {
        releases.push({ at: cursorPoint(), button: 1 });
      } else {
        const held = touches.get(single.id);
        releases.push({ at: held ? pointAt(held.x, held.y) : null, button: 1 });
      }
    }
    if (single) clearSingleTimers(single);
    single = null;
    touches.clear();
    pinch = null;
    twoFinger = null;
    lastTapAt = null;
    lastWatchTap = null;
    lastSyntheticDblclickAt = null;
    panning = null;
    panMotion = null;
    wheelY = 0;
    wheelX = 0;
    dropPendingPointer();
    dropPendingCursor();
    lastCursorFrameAt = null;
    endCursorMotion();
    const hadLongPress = longPressShown;
    longPressShown = false;
    const hadCursor = cursor !== null || cursorShown !== null || cursorRemote !== null;
    cursor = null;
    cursorShown = null;
    cursorRemote = null;
    // Teardown runs from an effect callback as well as from events; the
    // control state is read once here rather than tracked.
    if (!untrack(options.controlled)) {
      if (hadLongPress) options.onLongPress?.(null);
      if (hadCursor) options.onCursor?.(null);
      resetting = false;
      return;
    }
    if (hadLongPress) options.onLongPress?.(null);
    if (hadCursor) options.onCursor?.(null);
    for (const release of releases) sendPointButton(release.at, release.button, false);
    for (const button of buttons) send({ kind: "button", button, pressed: false });
    resetting = false;
  }

  // Cancels the active touch gesture without treating it as a completed
  // gesture, optionally releasing the button it holds (when the viewer still
  // holds the screen and can send the release).
  function abortTouchGestures(releaseButtons: boolean) {
    const releases: { at: { x: number; y: number } | null; button: number }[] = [];
    if (single?.sent) {
      if (single.mode === "trackpad") {
        releases.push({ at: cursorPoint(), button: 1 });
      } else {
        const held = touches.get(single.id);
        releases.push({ at: held ? pointAt(held.x, held.y) : null, button: 1 });
      }
    }
    if (single) clearSingleTimers(single);
    single = null;
    touches.clear();
    pinch = null;
    twoFinger = null;
    lastTapAt = null;
    lastWatchTap = null;
    lastSyntheticDblclickAt = null;
    if (panning?.source === "touch") panning = null;
    panMotion = null;
    wheelY = 0;
    wheelX = 0;
    dropPendingCursor();
    lastCursorFrameAt = null;
    endCursorMotion();
    const hadLongPress = longPressShown;
    longPressShown = false;
    const hadCursor = cursor !== null || cursorShown !== null || cursorRemote !== null;
    cursor = null;
    cursorShown = null;
    cursorRemote = null;
    if (hadLongPress) options.onLongPress?.(null);
    if (hadCursor) options.onCursor?.(null);
    if (releaseButtons) {
      for (const release of releases) sendPointButton(release.at, release.button, false);
    }
  }

  // Reads the live mode and control closures and cancels any gesture that
  // belonged to a previous value. Called before events and by flush(), which
  // the panel may call right after changing the toggle or losing control.
  function reconcile() {
    if (detached || resetting) return;
    const controlled = untrack(options.controlled);
    const mode = untrack(readMode);
    const scroll = untrack(readScroll);
    const previousControlled = lastControlled;
    const previousMode = lastMode;
    const previousScroll = lastScrollMode;
    lastControlled = controlled;
    lastMode = mode;
    lastScrollMode = scroll;
    if (previousControlled === null) {
      if (controlled && mode === "trackpad") ensureCursor();
      return;
    }
    if (previousControlled !== controlled) {
      // Leaving control drops the remote gesture locally; the Space releases
      // what the Computer injected. Gaining control must not continue a
      // watched pan as remote input either.
      abortTouchGestures(false);
      if (controlled && mode === "trackpad") ensureCursor();
      return;
    }
    if (previousMode !== null && previousMode !== mode) {
      if (controlled || single !== null || cursor !== null || longPressShown) {
        abortTouchGestures(controlled);
      }
      if (controlled && mode === "trackpad") ensureCursor();
      return;
    }
    if (previousScroll !== null && previousScroll !== scroll) {
      if (controlled && single?.mode === "direct") {
        const s = single;
        const held = touches.get(s.id);
        const release = s.sent && held ? { at: pointAt(held.x, held.y), button: 1 } : null;
        clearSingleTimers(s);
        single = null;
        touches.delete(s.id);
        lastTapAt = null;
        panMotion = null;
        wheelY = 0;
        wheelX = 0;
        clearLongPressRing();
        if (release && controlled) sendPointButton(release.at, release.button, false);
      }
    }
    if (controlled && mode === "trackpad") ensureCursor();
  }

  // ---- Touch gestures ------------------------------------------------------

  function onTouchDown(event: PointerEvent) {
    event.preventDefault();
    // A new gesture starts with the 60Hz calibration instead of inheriting the
    // interval since a previous gesture's last cursor frame.
    lastCursorFrameAt = null;
    flushPointer();
    capture(event.pointerId);
    const startedAt = now();
    const touch: Touch = {
      id: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      startedAt,
      x: event.clientX,
      y: event.clientY,
      inert: false,
    };
    touches.set(event.pointerId, touch);
    const controlled = options.controlled();
    const mode = modeFor(event);
    if (controlled) lastWatchTap = null;
    if (touches.size > 1) lastWatchTap = null;

    if (touches.size === 1) {
      if (!controlled) {
        // Watching: one finger moves the picture instead of the desktop.
        panning = { x: event.clientX, y: event.clientY, source: "touch" };
        beginPanMotion(event.clientX, event.clientY, event.timeStamp);
        return;
      }
      if (mode === "trackpad") {
        ensureCursor();
        const secondTap = lastTapAt !== null && startedAt - lastTapAt <= DOUBLE_TAP_MS;
        lastTapAt = null;
        single = {
          id: event.pointerId,
          mode: "trackpad",
          pen: false,
          startX: event.clientX,
          startY: event.clientY,
          startedAt,
          sent: false,
          longPressed: false,
          scrolling: false,
          secondTap,
          cursorDriven: false,
          pendingDx: 0,
          pendingDy: 0,
          armTimer: null,
          progressTimer: null,
          completeTimer: null,
          holdTimer: null,
        };
        if (secondTap) scheduleTapHold(single);
        return;
      }
      // Direct touch: the press waits here for a tap, a drag, a scroll, or a
      // long press. A finger does not ask for the hidden text field, or every
      // touch would open a keyboard.
      single = {
        id: event.pointerId,
        mode: "direct",
        pen: event.pointerType === "pen",
        startX: event.clientX,
        startY: event.clientY,
        startedAt,
        sent: false,
        longPressed: false,
        scrolling: false,
        secondTap: false,
        cursorDriven: false,
        pendingDx: 0,
        pendingDy: 0,
        armTimer: null,
        progressTimer: null,
        completeTimer: null,
        holdTimer: null,
      };
      scheduleDirectLongPress(single);
      return;
    }

    if (touches.size === 2) {
      if (!controlled) {
        // Watching: two fingers pinch and pan the picture locally.
        startPinch(event.timeStamp);
        return;
      }
      if (mode === "trackpad") {
        // A finger left over from a finished two-finger gesture does not start
        // another one with the next arrival.
        const values = [...touches.values()];
        if (values.some((entry) => entry.inert)) {
          touch.inert = true;
          return;
        }
        // A second finger landing does not apply the first finger's buffered
        // cursor movement: the two-finger gesture owns the picture now, so a
        // pending frame is dropped instead of shifting the cursor.
        dropPendingCursor();
        lastCursorFrameAt = null;
        endCursorMotion();
        if (single) {
          if (single.sent && single.mode === "trackpad") {
            const at = cursorPoint();
            if (at) sendPointButton(at, 1, false);
          }
          clearSingleTimers(single);
          single = null;
        }
        lastTapAt = null;
        startTrackpadTwoFinger(event.timeStamp);
        return;
      }
      // Direct touch: the second finger turns the gesture into a local pinch,
      // and any left button the first finger held is released first.
      if (single) {
        if (single.sent) {
          const held = touches.get(single.id);
          if (held) sendButton(held, 1, false);
        }
        clearSingleTimers(single);
        clearLongPressRing();
        single = null;
      }
      startPinch(event.timeStamp);
      return;
    }

    // A third finger is inert; the first two keep the gesture.
    touch.inert = true;
  }

  function onTouchMove(event: PointerEvent) {
    const touch = touches.get(event.pointerId);
    if (!touch) return;
    const dx = event.clientX - touch.x;
    const dy = event.clientY - touch.y;
    touch.x = event.clientX;
    touch.y = event.clientY;
    if (touch.inert) return;
    const controlled = options.controlled();
    const mode = modeFor(event);

    if (activeTouches().length >= 2) {
      if (!controlled) {
        if (pinch) {
          const [first, second] = activeTouches();
          if (!first || !second) return;
          const distance = Math.hypot(second.x - first.x, second.y - first.y);
          const centerX = (first.x + second.x) / 2;
          const centerY = (first.y + second.y) / 2;
          if (pinch.distance > 0 && distance > 0) {
            options.view?.zoomAt(distance / pinch.distance, centerX, centerY);
          }
          const panX = centerX - pinch.centerX;
          const panY = centerY - pinch.centerY;
          options.view?.panBy(panX, panY);
          pinch = { distance, centerX, centerY };
          movePanMotion(centerX, centerY, event.timeStamp, panX !== 0 || panY !== 0);
        }
        return;
      }
      if (mode === "trackpad") {
        moveTrackpadTwoFinger(event);
        return;
      }
      if (!pinch) return;
      const [first, second] = activeTouches();
      if (!first || !second) return;
      const distance = Math.hypot(second.x - first.x, second.y - first.y);
      const centerX = (first.x + second.x) / 2;
      const centerY = (first.y + second.y) / 2;
      if (pinch.distance > 0 && distance > 0) {
        options.view?.zoomAt(distance / pinch.distance, centerX, centerY);
      }
      const panX = centerX - pinch.centerX;
      const panY = centerY - pinch.centerY;
      options.view?.panBy(panX, panY);
      pinch = { distance, centerX, centerY };
      movePanMotion(centerX, centerY, event.timeStamp, panX !== 0 || panY !== 0);
      return;
    }

    if (!controlled) {
      if (panning?.source === "touch") {
        if (Math.hypot(touch.x - touch.startX, touch.y - touch.startY) >= TOUCH_SLOP) {
          lastWatchTap = null;
        }
        options.view?.panBy(dx, dy);
        panning = { x: event.clientX, y: event.clientY, source: "touch" };
        movePanMotion(event.clientX, event.clientY, event.timeStamp, dx !== 0 || dy !== 0);
      }
      return;
    }

    if (mode === "trackpad") {
      if (touch.inert || !single || single.id !== event.pointerId || single.mode !== "trackpad") {
        return;
      }
      if (!single.sent && !single.cursorDriven) {
        // Before a first touch leaves the tap slop its movement is buffered:
        // a tap's jitter must not move the cursor, and a tap that lifts
        // discards it. A second touch waits for a drag or a hold the same
        // way, so a plain second tap clicks where the cursor already is.
        single.pendingDx += dx;
        single.pendingDy += dy;
        const moved = Math.hypot(touch.x - single.startX, touch.y - single.startY);
        if (single.secondTap) {
          if (moved >= TOUCH_SLOP) startTapDrag(single);
          return;
        }
        if (moved < TOUCH_SLOP) return;
        single.cursorDriven = true;
        const pendingX = single.pendingDx;
        const pendingY = single.pendingDy;
        single.pendingDx = 0;
        single.pendingDy = 0;
        scheduleCursorMove(pendingX, pendingY);
        startCursorMotion();
        return;
      }
      // Both a hover and a held drag move the virtual cursor relatively.
      scheduleCursorMove(dx, dy);
      startCursorMotion();
      return;
    }

    if (!single || single.id !== event.pointerId || single.mode !== "direct") return;
    if (single.longPressed) return;
    const moved = Math.hypot(touch.x - single.startX, touch.y - single.startY);
    if (single.sent) {
      const at = pointAt(touch.x, touch.y);
      if (at) send({ kind: "pointer", x: at.x, y: at.y });
      return;
    }
    if (single.scrolling) {
      wheelPixels(-dx, -dy);
      return;
    }
    single.pendingDx += dx;
    single.pendingDy += dy;
    if (moved >= TOUCH_SLOP) {
      // Once the finger leaves the long-press slop the ring clears even while
      // the gesture is still deciding between tap and drag.
      clearLongPressTimers(single);
      clearLongPressRing();
    }
    if (moved >= TOUCH_SLOP) {
      if (options.scrollMode?.() === true) {
        single.scrolling = true;
        const scrollX = single.pendingDx;
        const scrollY = single.pendingDy;
        single.pendingDx = 0;
        single.pendingDy = 0;
        wheelPixels(-scrollX, -scrollY);
      } else {
        single.sent = true;
        single.pendingDx = 0;
        single.pendingDy = 0;
        const start = pointAt(single.startX, single.startY);
        if (start) send({ kind: "pointer", x: start.x, y: start.y });
        send({ kind: "button", button: 1, pressed: true });
        const at = pointAt(touch.x, touch.y);
        if (at) send({ kind: "pointer", x: at.x, y: at.y });
      }
    }
  }

  function onTouchUp(event: PointerEvent) {
    const touch = touches.get(event.pointerId);
    if (!touch) return;
    // Ending a gesture clears the cursor frame clock so the next gesture's
    // first frame is not measured across the pause.
    lastCursorFrameAt = null;
    flushPointer();
    touch.x = event.clientX;
    touch.y = event.clientY;
    if (touch.inert) {
      touches.delete(event.pointerId);
      return;
    }
    const controlled = options.controlled();

    if (twoFinger) {
      // The first finger to lift decides whether the pair was a tap, a
      // pinch, or a scroll; the remaining finger is inert until it lifts.
      const two = twoFinger;
      const [first, second] = activeTouches();
      const distance =
        first && second ? Math.hypot(second.x - first.x, second.y - first.y) : two.startDistance;
      const centerX = first && second ? (first.x + second.x) / 2 : two.startCenterX;
      const centerY = first && second ? (first.y + second.y) / 2 : two.startCenterY;
      const offsetX = centerX - two.startCenterX;
      const offsetY = centerY - two.startCenterY;
      const change =
        two.startDistance > 0 ? Math.abs(distance / two.startDistance - 1) : distance > 0 ? 1 : 0;
      const tap =
        two.mode === "pending" &&
        now() - two.startedAt < TWO_FINGER_TAP_MS &&
        Math.hypot(offsetX, offsetY) < TWO_FINGER_TAP_SLOP &&
        change + PINCH_EPSILON < PINCH_CHANGE;
      const wasPinch = two.mode === "pinch";
      twoFinger = null;
      single = null;
      touches.delete(event.pointerId);
      for (const remaining of activeTouches()) remaining.inert = true;
      if (tap) {
        // A short, still two-finger tap is the trackpad's right click.
        cursorClick(3);
        cancelPanMotion();
      } else if (wasPinch) {
        finishPan(event.timeStamp);
      } else {
        cancelPanMotion();
      }
      return;
    }

    if (pinch && activeTouches().some((entry) => entry.id === event.pointerId)) {
      touches.delete(event.pointerId);
      const remaining = activeTouches()[0];
      pinch = null;
      single = null;
      if (controlled) {
        // The controlled local pinch is over; the remaining finger does not
        // start a remote gesture.
        panning = null;
        finishPan(event.timeStamp);
      } else {
        // Watching: the remaining finger keeps panning the picture.
        panning = remaining ? { x: remaining.x, y: remaining.y, source: "touch" } : null;
        if (remaining) rebasePanMotion(remaining.x, remaining.y, event.timeStamp);
        else finishPan(event.timeStamp);
      }
      return;
    }

    // Watching: a short one-finger tap that did not pan. Two taps close
    // together in time and place toggle the picture zoom, as a double click
    // does with a mouse.
    if (!controlled && !single && !pinch && !twoFinger && activeTouches().length === 1) {
      const moved = Math.hypot(touch.x - touch.startX, touch.y - touch.startY);
      const elapsed = now() - touch.startedAt;
      if (moved < TOUCH_SLOP && elapsed < LONG_PRESS_MS) {
        const at = now();
        const previous = lastWatchTap;
        if (
          previous &&
          at - previous.at <= DOUBLE_TAP_MS &&
          Math.hypot(touch.x - previous.x, touch.y - previous.y) <= WATCH_DOUBLE_TAP_SLOP
        ) {
          lastWatchTap = null;
          lastSyntheticDblclickAt = now();
          // A tiny movement during the second tap is not a pan to hand to
          // inertia: the zoom transition must not be interrupted by a glide
          // that the same lift would start right after it.
          cancelPanMotion();
          options.view?.toggleZoom(touch.x, touch.y);
        } else {
          lastWatchTap = { x: touch.x, y: touch.y, at };
        }
      } else {
        lastWatchTap = null;
      }
    }

    if (single?.id === event.pointerId) {
      if (single.mode === "trackpad") {
        const s = single;
        clearSingleTimers(s);
        // Apply the movement still waiting for its frame before deciding
        // where a tap lands.
        flushCursor();
        const elapsed = now() - s.startedAt;
        const moved = Math.hypot(touch.x - s.startX, touch.y - s.startY);
        if (s.sent) {
          // Tap-and-drag: release the held left button at the cursor's new
          // position; no synthetic click pair is sent. A second tap held long
          // enough to press also lands here, and its down/up pair is the
          // second click.
          const at = cursorPoint();
          if (at) {
            sendPointButton(at, 1, false);
            // A held second touch that never moved was the second click of a
            // double tap; a real drag shows no click feedback.
            if (moved < TOUCH_SLOP && elapsed < LONG_PRESS_MS) {
              options.onRipple?.({ kind: "left", x: at.x, y: at.y });
            }
          }
        } else if (!s.cursorDriven && moved < TOUCH_SLOP && elapsed < LONG_PRESS_MS) {
          cursorClick(1);
          lastTapAt = now();
        } else {
          lastTapAt = null;
        }
        endCursorMotion();
        single = null;
      } else {
        const s = single;
        clearSingleTimers(s);
        const elapsed = now() - s.startedAt;
        const moved = Math.hypot(touch.x - s.startX, touch.y - s.startY);
        if (s.longPressed) {
          // The right click already landed; the long press never clicks left.
          clearLongPressRing();
        } else if (s.sent) {
          // A drag the adapter started holds the left button; release it.
          sendButton(touch, 1, false);
        } else if (s.scrolling) {
          // A scrolling drag sends no click.
        } else if (elapsed >= LONG_PRESS_MS && moved < TOUCH_SLOP) {
          // The timer normally fires first; if the event loop was suspended,
          // the completed long press still owes its right click and never a
          // left click.
          fireLongPress(s);
          clearLongPressRing();
        } else if (moved < TOUCH_SLOP && elapsed < LONG_PRESS_MS) {
          touchClick(touch, 1);
        }
        single = null;
      }
    }
    touches.delete(event.pointerId);
    if (touches.size === 0) {
      pinch = null;
      if (panning?.source === "touch") panning = null;
      if (panMotion) finishPan(event.timeStamp);
    }
  }

  function onTouchCancel(event: PointerEvent) {
    const touch = touches.get(event.pointerId);
    // An inert third finger's cancel belongs to no gesture; the first two
    // fingers keep scrolling, pinching, or panning.
    if (touch?.inert === true) {
      touches.delete(event.pointerId);
      return;
    }
    const s = single;
    if (s?.id === event.pointerId) {
      if (s.sent) {
        if (s.mode === "trackpad") {
          const at = cursorPoint();
          if (at) sendPointButton(at, 1, false);
        } else if (touch) {
          sendButton(touch, 1, false);
        }
      }
      clearSingleTimers(s);
      clearLongPressRing();
      if (s.mode === "trackpad") dropPendingCursor();
      single = null;
    }
    endCursorMotion();
    lastWatchTap = null;
    lastCursorFrameAt = null;
    touches.delete(event.pointerId);
    pinch = null;
    if (twoFinger) {
      twoFinger = null;
    }
    // A cancelled touch ends its local pan abruptly and starts no inertia.
    cancelPanMotion();
    if (touches.size === 0) {
      if (panning?.source === "touch") panning = null;
      pinch = null;
    }
  }

  // ---- Mouse and pen -------------------------------------------------------

  function onPointerDown(event: PointerEvent) {
    reconcile();
    // A real mouse press owns any dblclick that follows it.
    if (!isTouchLike(event)) lastSyntheticDblclickAt = null;
    if (isTouchLike(event)) {
      onTouchDown(event);
      return;
    }
    if (!options.controlled()) {
      // Watching: a mouse drag moves the picture, not the desktop. Capture
      // the pointer so a release outside the canvas still ends the pan.
      panning = { x: event.clientX, y: event.clientY, source: "mouse" };
      beginPanMotion(event.clientX, event.clientY, event.timeStamp);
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
    reconcile();
    if (isTouchLike(event)) {
      onTouchUp(event);
      return;
    }
    if (panning?.source === "mouse") {
      panning = null;
      finishPan(event.timeStamp);
    }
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
    reconcile();
    if (isTouchLike(event)) {
      onTouchCancel(event);
      return;
    }
    if (panning?.source === "mouse") {
      panning = null;
      panMotion = null;
    }
    dropPendingPointer();
    const held = pointers.get(event.pointerId);
    pointers.delete(event.pointerId);
    if (held === undefined) return;
    if (!options.controlled()) return;
    for (const button of held) send({ kind: "button", button, pressed: false });
  }

  function onPointerMove(event: PointerEvent) {
    reconcile();
    if (isTouchLike(event)) {
      onTouchMove(event);
      return;
    }
    if (!options.controlled()) {
      if (panning?.source === "mouse") {
        const dx = event.clientX - panning.x;
        const dy = event.clientY - panning.y;
        panning = { x: event.clientX, y: event.clientY, source: "mouse" };
        options.view?.panBy(dx, dy);
        movePanMotion(event.clientX, event.clientY, event.timeStamp, dx !== 0 || dy !== 0);
      }
      return;
    }
    const at = point(event);
    if (at) schedulePointer(at);
  }

  function onWheel(event: WheelEvent) {
    reconcile();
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
    wheelPixels(event.deltaX * scale, event.deltaY * scale);
  }

  // A watched picture answers a double click with the closer look. A
  // controlled one keeps both clicks for the desktop.
  function onDoubleClick(event: MouseEvent) {
    if (options.controlled()) return;
    if (
      lastSyntheticDblclickAt !== null &&
      now() - lastSyntheticDblclickAt <= TOUCH_SYNTHETIC_DBLCLICK_MS
    ) {
      // The touch/pen double tap already toggled the zoom in onTouchUp; the
      // browser's synthesized dblclick for the same taps is not a second one.
      lastSyntheticDblclickAt = null;
      event.preventDefault();
      return;
    }
    event.preventDefault();
    cancelPanMotion();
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
      case "+":
        options.view.zoomStep?.(1);
        break;
      case "-":
        options.view.zoomStep?.(-1);
        break;
      case "0":
        options.view.toggleFitHundred?.();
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
      // action. Timers, frames, the long-press ring, and the trackpad cursor
      // are cleared with it.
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
      reconcile();
      flushCursor();
      flushPointer();
    },
  };
}
