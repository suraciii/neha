// The Screen panel's touch and pointer gesture runtime: its touch modes, the
// virtual cursor and transient rings, release inertia, edge auto-pan, and the
// direct-touch right-edge scroll strip. Signals and timers live here; the
// panel keeps the connection, viewport, and keyboard state and supplies the
// callbacks this runtime drives.
import { createSignal, untrack } from "solid-js";
import type { ScreenIntent } from "@/shared/api";
import type { ControlEvent } from "../model/input";
import type { ScreenState } from "../model/screen";
import type { ScreenSize, ScreenTransform } from "../model/screenViewport";
import {
  edgePanVelocity,
  type Inertia,
  startInertia,
  stepInertia,
  TOUCH_SLOP,
  type TouchMode,
} from "../model/trackpad";
import {
  displayPointFor,
  INTENT_RING_MS,
  prefersReducedMotion,
  RIPPLE_MS,
  STAGE_ANIMATION_MS,
  WHEEL_STEP,
} from "./screenSupport";

export interface ScreenTouchInputs {
  state: () => ScreenState;
  readOnly: () => boolean;
  controlled: () => boolean;
  inputMode: () => "mouse" | "touch";
  view: () => ScreenTransform;
  display: () => ScreenSize | null;
  frame: () => ScreenSize;
  canPan: () => boolean;
  viewport: () => HTMLDivElement | undefined;
  panPicture: (dx: number, dy: number, animate?: boolean) => void;
  sendEvent: (event: ControlEvent) => void;
  flushInput: () => void;
}

export function createScreenTouch(inputs: ScreenTouchInputs) {
  const {
    state,
    readOnly,
    controlled,
    inputMode,
    view,
    display,
    frame,
    canPan,
    viewport,
    panPicture,
    sendEvent,
    flushInput,
  } = inputs;
  // How a controlled touch drives the desktop: right under the finger, or
  // through a virtual cursor that never sits under the finger. Leaving
  // trackpad also ends the direct-only scroll mode.
  const [touchMode, setTouchMode] = createSignal<TouchMode>("direct");
  // Direct touch's one-finger wheel switch, turning a drag on the picture into
  // remote scroll turns instead of pointer motion.
  const [scrollMode, setScrollMode] = createSignal(false);
  // The virtual pointer, a click's ripple, and the long-press progress ring,
  // all in display pixels as the input adapter reported them.
  const [cursor, setCursor] = createSignal<{ x: number; y: number } | null>(null);
  const [ripple, setRipple] = createSignal<{
    kind: "left" | "right";
    x: number;
    y: number;
    token: number;
  } | null>(null);
  const [longPress, setLongPress] = createSignal<{
    progress: number;
    x: number;
    y: number;
  } | null>(null);
  // The Bot's pointer point while watching, drawn by its own signal and timer
  // so a touch ripple can never clear it and a view change clears it alone.
  const [intentRing, setIntentRing] = createSignal<{
    x: number;
    y: number;
    token: number;
  } | null>(null);
  // Only a programmatic view change animates; a finger or wheel that moves the
  // picture never waits for a transition.
  const [stageAnimate, setStageAnimate] = createSignal(false);
  // Timers and animation frames the runtime owns; mode changes and teardown
  // clear them.
  let rippleTimer: ReturnType<typeof setTimeout> | null = null;
  let rippleToken = 0;
  let intentRingTimer: ReturnType<typeof setTimeout> | null = null;
  let intentRingToken = 0;
  let stageTimer: ReturnType<typeof setTimeout> | null = null;
  // The action whose point already left its ring, so a resolution change does
  // not ring the same action twice.
  let lastIntentRing: ScreenIntent | null = null;
  let inertia: Inertia | null = null;
  let inertiaFrame: number | null = null;
  let inertiaLast = 0;
  let edgePanFrame: number | null = null;
  let edgePanLast = 0;
  // Whether a single trackpad finger is actively driving the virtual cursor.
  let cursorActive = false;
  // The edge scroll strip's pointer drag and wheel accumulator.
  let edgeScrollPointer: number | null = null;
  let edgeScrollTarget: HTMLElement | null = null;
  let edgeScrollLastY = 0;
  let edgeScrollStartX = 0;
  let edgeScrollStartY = 0;
  let edgeScrollMoved = false;
  let edgeScrollDirection = 0;
  let edgeScrollAccum = 0;

  // A click leaves a brief monochrome ring; the timer clears it even under
  // reduced motion, where the stylesheet drops the scale animation.
  function showRipple(spot: { kind: "left" | "right"; x: number; y: number }) {
    if (typeof setTimeout !== "function") return;
    if (rippleTimer !== null) clearTimeout(rippleTimer);
    rippleToken += 1;
    setRipple({ ...spot, token: rippleToken });
    rippleTimer = setTimeout(() => {
      rippleTimer = null;
      setRipple(null);
    }, RIPPLE_MS);
  }

  function clearRipple() {
    if (rippleTimer !== null) clearTimeout(rippleTimer);
    rippleTimer = null;
    setRipple(null);
  }

  // The Bot's pointer ring has its own timer and token: a touch ripple that
  // clears or restarts never touches it, and a view change clears only this
  // ring without disturbing the reader's own feedback.
  function showIntentRing(point: { x: number; y: number }) {
    if (typeof setTimeout !== "function") return;
    if (intentRingTimer !== null) clearTimeout(intentRingTimer);
    intentRingToken += 1;
    const token = intentRingToken;
    setIntentRing({ ...point, token });
    intentRingTimer = setTimeout(() => {
      intentRingTimer = null;
      if (intentRingToken === token) setIntentRing(null);
    }, INTENT_RING_MS);
  }

  function clearIntentRing() {
    if (intentRingTimer !== null) clearTimeout(intentRingTimer);
    intentRingTimer = null;
    intentRingToken += 1;
    setIntentRing(null);
  }

  function clearTouchOverlays() {
    cursorActive = false;
    stopEdgePan();
    setCursor(null);
    setLongPress(null);
    clearRipple();
    resetEdgeScroll();
  }

  // The stage transition only exists for the 200ms a programmatic view change
  // takes to settle; clearing it afterwards keeps a following gesture instant.
  function setStageAnimation(animate: boolean) {
    if (!animate) {
      if (stageTimer !== null) {
        clearTimeout(stageTimer);
        stageTimer = null;
      }
      setStageAnimate(false);
      return;
    }
    setStageAnimate(true);
    if (typeof setTimeout !== "function") return;
    if (stageTimer !== null) clearTimeout(stageTimer);
    stageTimer = setTimeout(() => {
      stageTimer = null;
      setStageAnimate(false);
    }, STAGE_ANIMATION_MS);
  }

  // Pans the picture as a release's inertia glides. The velocity and the
  // displacement are CSS pixels per millisecond, as `onPanEnd` reports them.
  function stopInertia() {
    if (inertiaFrame !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(inertiaFrame);
    }
    inertiaFrame = null;
    inertia = null;
    inertiaLast = 0;
  }

  function beginInertia(velocity: { x: number; y: number }) {
    if (prefersReducedMotion()) return;
    if (untrack(state) !== "live") return;
    if (!untrack(canPan)) return;
    if (typeof requestAnimationFrame !== "function") return;
    stopInertia();
    const started = startInertia(velocity);
    if (started.done) return;
    inertia = started;
    inertiaFrame = requestAnimationFrame(stepInertiaFrame);
  }

  function stepInertiaFrame(now: number) {
    inertiaFrame = null;
    const active = inertia;
    if (!active || active.done) {
      inertia = null;
      return;
    }
    if (untrack(state) !== "live") {
      stopInertia();
      return;
    }
    const elapsed = inertiaLast === 0 ? 16.6667 : Math.min(now - inertiaLast, 50);
    inertiaLast = now;
    const delta = stepInertia(active, elapsed);
    if (delta.x !== 0 || delta.y !== 0) {
      const before = untrack(view);
      panPicture(delta.x, delta.y, false);
      const after = untrack(view);
      // A clamped pan changes nothing; the glide does not keep spinning.
      if (before.x === after.x && before.y === after.y) {
        inertia = null;
        return;
      }
    }
    if (active.done) {
      inertia = null;
      return;
    }
    inertiaFrame = requestAnimationFrame(stepInertiaFrame);
  }

  // Trackpad edge auto-pan: while the virtual cursor sits in the outer band of
  // the viewport and a single finger is actively moving it over a zoomed
  // picture, the view follows it at a smooth speed. The loop starts only when
  // a finger actually drives the cursor and stops the moment the finger lifts,
  // the cursor leaves the band, or the picture reaches its clamp.
  function stopEdgePan() {
    if (edgePanFrame !== null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(edgePanFrame);
    }
    edgePanFrame = null;
    edgePanLast = 0;
  }

  function edgePanAllowed() {
    return (
      untrack(controlled) &&
      !untrack(readOnly) &&
      untrack(state) === "live" &&
      untrack(inputMode) === "touch" &&
      untrack(touchMode) === "trackpad" &&
      untrack(canPan)
    );
  }

  function cursorEdgeVelocity(pointOverride?: { x: number; y: number } | null) {
    if (!edgePanAllowed() || !cursorActive) return { x: 0, y: 0 };
    const point = pointOverride ?? untrack(cursor);
    const room = untrack(frame);
    if (!point || room.width <= 0 || room.height <= 0) return { x: 0, y: 0 };
    const current = untrack(view);
    return edgePanVelocity(
      { x: current.x + point.x * current.scale, y: current.y + point.y * current.scale },
      room,
    );
  }

  function edgePanWanted(pointOverride?: { x: number; y: number } | null) {
    if (!edgePanAllowed() || !cursorActive) return false;
    const velocity = cursorEdgeVelocity(pointOverride);
    return velocity.x !== 0 || velocity.y !== 0;
  }

  // Called whenever the cursor, its motion, the mode, or the view changes:
  // start the follow loop only when there is a real edge push to follow, and
  // stop it immediately when the push disappears. The callback passes its own
  // point so a signal write not yet visible to the read does not look idle.
  function updateEdgePan(pointOverride?: { x: number; y: number } | null) {
    if (edgePanWanted(pointOverride)) startEdgePan(pointOverride);
    else stopEdgePan();
  }

  function startEdgePan(pointOverride?: { x: number; y: number } | null) {
    if (edgePanFrame !== null || !edgePanWanted(pointOverride)) return;
    if (typeof requestAnimationFrame !== "function") return;
    edgePanLast = 0;
    edgePanFrame = requestAnimationFrame(stepEdgePan);
  }

  function stepEdgePan(now: number) {
    edgePanFrame = null;
    if (!edgePanWanted()) return;
    const elapsed = edgePanLast === 0 ? 16.6667 : Math.min(now - edgePanLast, 50);
    edgePanLast = now;
    // `edgePanVelocity` reports CSS pixels per second in the direction the
    // cursor pushes; `panBy` translates the picture the opposite way, so the
    // content under the cursor follows it.
    const velocity = cursorEdgeVelocity();
    if (velocity.x !== 0 || velocity.y !== 0) {
      const before = untrack(view);
      panPicture((-velocity.x * elapsed) / 1000, (-velocity.y * elapsed) / 1000, false);
      const after = untrack(view);
      // A clamped picture cannot move further; stop the loop until the finger
      // moves the cursor again instead of spinning on the edge.
      if (before.x === after.x && before.y === after.y && before.scale === after.scale) {
        stopEdgePan();
        return;
      }
    }
    if (!edgePanWanted()) return;
    edgePanFrame = requestAnimationFrame(stepEdgePan);
  }

  // Where a newly created virtual cursor starts: the centre of the visible part
  // of the picture, so a zoomed picture opens with the pointer in view rather
  // than at the centre of the whole canvas.
  function cursorStartPoint(): { x: number; y: number } | null {
    const size = display();
    const room = frame();
    if (!size || room.width <= 0 || room.height <= 0) return null;
    const current = view();
    if (!Number.isFinite(current.scale) || current.scale <= 0) return null;
    const x = (room.width / 2 - current.x) / current.scale;
    const y = (room.height / 2 - current.y) / current.scale;
    return {
      x: Math.min(Math.max(Math.round(x), 0), size.width - 1),
      y: Math.min(Math.max(Math.round(y), 0), size.height - 1),
    };
  }

  // The mode switch asks the model for a new gesture language; the closures it
  // reads change immediately, so no gesture leaks across the switch.
  function selectTouchMode(next: TouchMode) {
    if (untrack(touchMode) === next) return;
    setTouchMode(next);
    if (next !== "direct") setScrollMode(false);
    clearTouchOverlays();
    stopInertia();
    stopEdgePan();
    // The adapter reads the mode live; a flush ends whatever touch gesture the
    // old mode had in flight right now.
    flushInput();
  }

  function toggleScrollMode() {
    setScrollMode((on) => !on);
    resetEdgeScroll();
    flushInput();
  }

  // The direct-touch right-edge strip: vertical drags turn into wheel turns
  // with a 40px accumulator, so a slow drag still moves the remote page. A
  // tap shorter than the touch slop is forwarded as a left click at the display
  // point it covers, so the strip never steals a click at the right edge.
  function edgeScrollDown(event: PointerEvent) {
    if (edgeScrollPointer !== null) return;
    event.preventDefault();
    edgeScrollPointer = event.pointerId;
    edgeScrollTarget = event.currentTarget instanceof HTMLElement ? event.currentTarget : null;
    edgeScrollLastY = event.clientY;
    edgeScrollStartX = event.clientX;
    edgeScrollStartY = event.clientY;
    edgeScrollMoved = false;
    edgeScrollDirection = 0;
    edgeScrollAccum = 0;
    const target = event.currentTarget;
    if (target instanceof HTMLElement && typeof target.setPointerCapture === "function") {
      try {
        target.setPointerCapture(event.pointerId);
      } catch {
        // The pointer is already gone; the browser sends its release itself.
      }
    }
  }

  function edgeScrollMove(event: PointerEvent) {
    if (edgeScrollPointer !== event.pointerId) return;
    event.preventDefault();
    if (
      !edgeScrollMoved &&
      Math.hypot(event.clientX - edgeScrollStartX, event.clientY - edgeScrollStartY) >= TOUCH_SLOP
    ) {
      edgeScrollMoved = true;
    }
    const dy = event.clientY - edgeScrollLastY;
    edgeScrollLastY = event.clientY;
    if (dy !== 0) {
      const direction = Math.sign(dy);
      // Reversing the drag starts a fresh accumulator instead of letting the
      // old direction's residual cancel the first turns of the new one.
      if (edgeScrollDirection !== 0 && direction !== edgeScrollDirection) edgeScrollAccum = 0;
      edgeScrollDirection = direction;
    }
    // Natural scrolling: a finger moving up scrolls the remote page down.
    edgeScrollAccum -= dy;
    const steps = Math.trunc(edgeScrollAccum / WHEEL_STEP);
    edgeScrollAccum -= steps * WHEEL_STEP;
    if (steps !== 0) sendEvent({ kind: "wheel", delta: steps });
  }

  function edgeScrollEnd(event: PointerEvent) {
    if (edgeScrollPointer !== event.pointerId) return;
    const wasTap =
      event.type === "pointerup" &&
      !edgeScrollMoved &&
      Math.hypot(event.clientX - edgeScrollStartX, event.clientY - edgeScrollStartY) < TOUCH_SLOP;
    edgeScrollPointer = null;
    edgeScrollTarget = null;
    edgeScrollLastY = 0;
    edgeScrollStartX = 0;
    edgeScrollStartY = 0;
    edgeScrollMoved = false;
    edgeScrollDirection = 0;
    edgeScrollAccum = 0;
    const target = event.currentTarget;
    if (target instanceof HTMLElement && typeof target.releasePointerCapture === "function") {
      try {
        target.releasePointerCapture(event.pointerId);
      } catch {
        // Capture already ended.
      }
    }
    if (wasTap) forwardEdgeTap(event.clientX, event.clientY);
  }

  // Maps a client point on the edge strip through the current local transform
  // to the display pixel it covers and sends a remote left click there.
  function forwardEdgeTap(clientX: number, clientY: number) {
    const room = viewport();
    const size = display();
    if (!room || !size) return;
    const current = untrack(view);
    if (!Number.isFinite(current.scale) || current.scale <= 0) return;
    const rect = room.getBoundingClientRect();
    const x = Math.round((clientX - rect.left - current.x) / current.scale);
    const y = Math.round((clientY - rect.top - current.y) / current.scale);
    // A tap on the strip beside a letterboxed picture has no display pixel;
    // forwarding a clamped corner would click somewhere the reader never hit.
    if (x < 0 || y < 0 || x >= size.width || y >= size.height) return;
    flushInput();
    sendEvent({ kind: "pointer", x, y });
    sendEvent({ kind: "button", button: 1, pressed: true });
    sendEvent({ kind: "button", button: 1, pressed: false });
  }

  // The strip is hidden by a mode switch, a lost connection, or closing the
  // panel. A pointer still down on it must not keep the drag armed for the
  // next time the strip appears, so forget the gesture and release capture.
  function resetEdgeScroll() {
    const pointer = edgeScrollPointer;
    const target = edgeScrollTarget;
    edgeScrollPointer = null;
    edgeScrollTarget = null;
    edgeScrollLastY = 0;
    edgeScrollStartX = 0;
    edgeScrollStartY = 0;
    edgeScrollMoved = false;
    edgeScrollDirection = 0;
    edgeScrollAccum = 0;
    if (pointer !== null && target && typeof target.releasePointerCapture === "function") {
      try {
        target.releasePointerCapture(pointer);
      } catch {
        // Capture already ended with the hidden strip.
      }
    }
  }

  function edgeScrollKeyDown(event: KeyboardEvent) {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    sendEvent({ kind: "wheel", delta: event.key === "ArrowDown" ? 1 : -1 });
  }

  function setCursorActive(active: boolean) {
    cursorActive = active;
  }

  function resetIntentHistory() {
    lastIntentRing = null;
  }

  // A new screen action that names a point leaves one soft ring where the Bot
  // points, unless that action already rang.
  function showIntentFor(
    intent: ScreenIntent | null,
    size: ScreenSize | null,
    onScreen: boolean,
  ): void {
    if (!intent || intent === lastIntentRing) return;
    if (!onScreen || !size) return;
    const anchor = intent.point;
    if (!anchor) {
      lastIntentRing = intent;
      return;
    }
    const spot = displayPointFor(anchor, size);
    if (!spot) return;
    lastIntentRing = intent;
    showIntentRing(spot);
  }

  return {
    touchMode,
    scrollMode,
    cursor,
    ripple,
    longPress,
    intentRing,
    stageAnimate,
    setCursor,
    setLongPress,
    setScrollMode,
    showRipple,
    clearRipple,
    clearIntentRing,
    clearTouchOverlays,
    setStageAnimation,
    stopInertia,
    beginInertia,
    stopEdgePan,
    edgePanAllowed,
    updateEdgePan,
    setCursorActive,
    resetIntentHistory,
    cursorStartPoint,
    selectTouchMode,
    toggleScrollMode,
    edgeScrollDown,
    edgeScrollMove,
    edgeScrollEnd,
    edgeScrollKeyDown,
    resetEdgeScroll,
    showIntentFor,
  };
}
