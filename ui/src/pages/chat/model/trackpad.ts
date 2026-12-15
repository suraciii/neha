// The pure gesture math behind the screen's two touch modes and its local
// picture motion: long-press progress, relative pointer acceleration for
// trackpad mode, released-pan inertia, and edge auto-pan.
//
// `input.ts` owns the browser gestures and the wire frames; this module owns
// the numbers so the thresholds and curves are testable without a browser or
// a remote desktop.

// How a controlled touch moves the desktop pointer: right under the finger
// (direct), or through a virtual cursor (trackpad).
export type TouchMode = "direct" | "trackpad";

// Direct-touch long press: silent for the first 180ms, then the progress ring
// fills until the right click lands at 450ms. A finger that has moved at least
// TOUCH_SLOP never becomes a long press, a drag, or a tap beyond the slop.
export const LONG_PRESS_ARM_MS = 180;
export const LONG_PRESS_MS = 450;
export const TOUCH_SLOP = 6;

// Two fingers that move less than this and lift before TWO_FINGER_TAP_MS are
// a right click; once they move past it the gesture is a two-finger drag.
export const TWO_FINGER_TAP_SLOP = 8;
export const TWO_FINGER_TAP_MS = 250;

// A two-finger distance change of this fraction turns the gesture into a
// local pinch; below it, two-finger movement is remote scrolling.
export const PINCH_CHANGE = 0.15;

// A trackpad tap followed by a second touch within this window may become a
// double click or a tap-and-drag.
export const DOUBLE_TAP_MS = 300;

/**
 * How much of the long-press ring to show after `elapsedMs` with the finger
 * `movedPx` from where it landed.
 *
 * The ring is silent until LONG_PRESS_ARM_MS, fills linearly to 1 at
 * LONG_PRESS_MS, and is 0 (cancelled) as soon as the finger has moved
 * TOUCH_SLOP or more.
 */
export function longPressProgress(elapsedMs: number, movedPx: number): number {
  if (!Number.isFinite(elapsedMs) || !Number.isFinite(movedPx)) return 0;
  if (movedPx >= TOUCH_SLOP) return 0;
  if (elapsedMs <= LONG_PRESS_ARM_MS) return 0;
  if (elapsedMs >= LONG_PRESS_MS) return 1;
  return (elapsedMs - LONG_PRESS_ARM_MS) / (LONG_PRESS_MS - LONG_PRESS_ARM_MS);
}

// The distance at which the acceleration curve reaches twice the direct
// pointer movement, in display pixels per coalesced frame.
const ACCELERATION_REFERENCE = 50;
// A fast flick is capped so one browser event cannot throw the pointer
// across several screens.
const MAX_ACCELERATION = 8;
// The frame interval the acceleration curve is calibrated for. A 120Hz screen
// delivers half as much movement per frame, so the curve reads the distance
// per 60Hz frame and the caller still moves by this event's own delta.
export const POINTER_FRAME_MS = 1000 / 60;

/**
 * Speeds up a relative pointer delta for trackpad mode.
 *
 * The input is the finger's movement in display pixels since the last frame
 * (the adapter converts the browser's client pixels through the canvas
 * scale). A slow drag stays near 1:1 so single pixels are reachable; the gain
 * grows with the distance squared, reaching 2x at 50 display pixels and the
 * 8x ceiling around 140, so one fast flick crosses most of a 1280-wide
 * desktop. The direction is preserved and the magnitude is monotonic.
 *
 * `dtMs` is the time since the previous pointer frame, defaulting to one 60Hz
 * frame. The gain is computed from the movement one 60Hz frame would have
 * carried, so a 120Hz screen moves the same distance per second as a 60Hz one
 * instead of feeling half as fast.
 */
export function acceleratePointer(
  dx: number,
  dy: number,
  dtMs: number = POINTER_FRAME_MS,
): { x: number; y: number } {
  if (!Number.isFinite(dx) || !Number.isFinite(dy)) return { x: 0, y: 0 };
  const distance = Math.hypot(dx, dy);
  if (distance === 0) return { x: 0, y: 0 };
  const elapsed = Number.isFinite(dtMs) && dtMs > 0 ? dtMs : POINTER_FRAME_MS;
  const frames = elapsed / POINTER_FRAME_MS;
  const perFrame = distance / frames;
  const gain = Math.min(MAX_ACCELERATION, 1 + (perFrame / ACCELERATION_REFERENCE) ** 2);
  const x = dx * gain;
  const y = dy * gain;
  if (!Number.isFinite(x) || !Number.isFinite(y)) return { x: 0, y: 0 };
  return { x, y };
}

// Inertia follows the plan's 0.90 decay per 60fps frame and stops below
// 0.3 CSS pixels per frame. Velocities are CSS pixels per millisecond, the
// same unit `onPanEnd` reports.
export const INERTIA_FRAME_MS = 1000 / 60;
export const INERTIA_FRICTION = 0.9;
export const INERTIA_STOP_SPEED_PER_FRAME = 0.3;

// The continuous time constant whose exponential decay equals INERTIA_FRICTION
// after one frame: exp(-INERTIA_FRAME_MS / INERTIA_TAU_MS) === INERTIA_FRICTION.
const INERTIA_TAU_MS = -INERTIA_FRAME_MS / Math.log(INERTIA_FRICTION);

/**
 * A released local pan's velocity while its light inertia glides.
 *
 * `vx`/`vy` are CSS pixels per millisecond. `stepInertia` advances the object
 * in place, so the panel keeps one Inertia per release and drops it once
 * `done` is true.
 */
export interface Inertia {
  vx: number;
  vy: number;
  done: boolean;
}

/**
 * Starts the inertia of a local pan released with `velocity` in CSS pixels
 * per millisecond, in the direction of the picture's panBy translation.
 *
 * A release below the stop speed (or a non-finite velocity) is already done:
 * a tiny drift must not coast.
 */
export function startInertia(velocity: { x: number; y: number }): Inertia {
  const { x, y } = velocity;
  if (!Number.isFinite(x) || !Number.isFinite(y)) return { vx: 0, vy: 0, done: true };
  if (Math.hypot(x, y) * INERTIA_FRAME_MS < INERTIA_STOP_SPEED_PER_FRAME) {
    return { vx: 0, vy: 0, done: true };
  }
  return { vx: x, vy: y, done: false };
}

/**
 * Advances `inertia` by `elapsedMs` and returns the picture translation for
 * that interval, in CSS pixels, plus whether the glide has stopped.
 *
 * Velocity decays exactly by INERTIA_FRICTION per INERTIA_FRAME_MS, and the
 * returned displacement is the integral of that decay over the interval. The
 * glide ends before the next step once its speed drops below
 * INERTIA_STOP_SPEED_PER_FRAME pixels per frame.
 */
export function stepInertia(
  inertia: Inertia,
  elapsedMs: number,
): { x: number; y: number; done: boolean } {
  if (inertia.done) return { x: 0, y: 0, done: true };
  if (!Number.isFinite(elapsedMs) || elapsedMs <= 0) {
    return { x: 0, y: 0, done: inertia.done };
  }
  const factor = Math.exp(-elapsedMs / INERTIA_TAU_MS);
  const x = inertia.vx * INERTIA_TAU_MS * (1 - factor);
  const y = inertia.vy * INERTIA_TAU_MS * (1 - factor);
  inertia.vx *= factor;
  inertia.vy *= factor;
  if (
    !Number.isFinite(inertia.vx) ||
    !Number.isFinite(inertia.vy) ||
    Math.hypot(inertia.vx, inertia.vy) * INERTIA_FRAME_MS < INERTIA_STOP_SPEED_PER_FRAME
  ) {
    inertia.vx = 0;
    inertia.vy = 0;
    inertia.done = true;
  }
  return { x, y, done: inertia.done };
}

// The edge band is the outer 12% of the viewport on each side, and a cursor
// inside it pushes the view at up to 600 CSS pixels per second.
export const EDGE_PAN_MARGIN = 0.12;
export const EDGE_PAN_MAX_SPEED = 600;

/**
 * Returns how fast the local view should pan while the virtual cursor sits in
 * the viewport's edge band, in CSS pixels per second.
 *
 * `point` is the cursor in the viewport's CSS pixels and `viewport` is the
 * visible frame. Positive x means the view pans right (the cursor is near the
 * right edge), positive y means it pans down (near the bottom edge); the
 * speed grows from 0 at the inner edge of the band to `maxSpeed` at the
 * viewport edge, and the vector's magnitude never exceeds `maxSpeed`. The
 * center returns `{x: 0, y: 0}`. The panel glides the picture with
 * `panBy(-x * seconds, -y * seconds)` because `panBy` translates the picture
 * the opposite way; it also gates the call on a zoomed view.
 *
 * `marginFraction` defaults to EDGE_PAN_MARGIN and is clamped to 0..0.5;
 * `maxSpeed` defaults to EDGE_PAN_MAX_SPEED and must be positive.
 */
export function edgePanVelocity(
  point: { x: number; y: number },
  viewport: { width: number; height: number },
  marginFraction: number = EDGE_PAN_MARGIN,
  maxSpeed: number = EDGE_PAN_MAX_SPEED,
): { x: number; y: number } {
  if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) return { x: 0, y: 0 };
  if (
    !Number.isFinite(viewport.width) ||
    !Number.isFinite(viewport.height) ||
    viewport.width <= 0 ||
    viewport.height <= 0
  ) {
    return { x: 0, y: 0 };
  }
  if (!Number.isFinite(maxSpeed) || maxSpeed <= 0) return { x: 0, y: 0 };
  const margin = Number.isFinite(marginFraction)
    ? Math.min(Math.max(marginFraction, 0), 0.5)
    : EDGE_PAN_MARGIN;
  if (margin <= 0) return { x: 0, y: 0 };

  // A cursor that left the viewport (the clamp may lag a resize) pushes as
  // hard as the edge it crossed.
  const x = Math.min(Math.max(point.x, 0), viewport.width);
  const y = Math.min(Math.max(point.y, 0), viewport.height);
  const bandX = viewport.width * margin;
  const bandY = viewport.height * margin;

  let pushX = 0;
  let pushY = 0;
  if (x < bandX) pushX = -1 + x / bandX;
  else if (x > viewport.width - bandX) pushX = 1 - (viewport.width - x) / bandX;
  if (y < bandY) pushY = -1 + y / bandY;
  else if (y > viewport.height - bandY) pushY = 1 - (viewport.height - y) / bandY;

  if (pushX === 0 && pushY === 0) return { x: 0, y: 0 };
  // Each axis is a fraction of the cap; a corner can push on both axes, so
  // the combined speed is clamped to maxSpeed while keeping its direction.
  let vx = pushX * maxSpeed;
  let vy = pushY * maxSpeed;
  const speed = Math.hypot(vx, vy);
  if (speed > maxSpeed) {
    const scale = maxSpeed / speed;
    vx *= scale;
    vy *= scale;
  }
  if (!Number.isFinite(vx) || !Number.isFinite(vy)) return { x: 0, y: 0 };
  return { x: vx, y: vy };
}
