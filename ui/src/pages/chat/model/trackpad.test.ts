import { describe, expect, it } from "vitest";

import {
  acceleratePointer,
  EDGE_PAN_MAX_SPEED,
  edgePanVelocity,
  INERTIA_FRAME_MS,
  INERTIA_FRICTION,
  LONG_PRESS_ARM_MS,
  LONG_PRESS_MS,
  longPressProgress,
  POINTER_FRAME_MS,
  startInertia,
  stepInertia,
  TOUCH_SLOP,
} from "./trackpad";

describe("the direct-touch long press ring", () => {
  it("stays silent until the arm point, fills linearly to the threshold, then completes", () => {
    expect(longPressProgress(0, 0)).toBe(0);
    expect(longPressProgress(LONG_PRESS_ARM_MS, 0)).toBe(0);
    expect(longPressProgress(LONG_PRESS_ARM_MS + (LONG_PRESS_MS - LONG_PRESS_ARM_MS) / 2, 0)).toBe(
      0.5,
    );
    expect(longPressProgress(LONG_PRESS_MS, 0)).toBe(1);
    expect(longPressProgress(LONG_PRESS_MS + 1000, 0)).toBe(1);
    // A finger that moved past the slop cancels the ring at any elapsed time.
    expect(longPressProgress(LONG_PRESS_MS, TOUCH_SLOP)).toBe(0);
    expect(longPressProgress(LONG_PRESS_MS, TOUCH_SLOP + 10)).toBe(0);
    expect(longPressProgress(Number.NaN, 0)).toBe(0);
  });
});

describe("trackpad pointer acceleration", () => {
  it("keeps slow movement precise, speeds up a flick, and preserves direction", () => {
    expect(acceleratePointer(0, 0)).toEqual({ x: 0, y: 0 });
    const slow = acceleratePointer(1, 0);
    expect(slow.x).toBeGreaterThan(0.9);
    expect(slow.x).toBeLessThan(1.1);
    expect(acceleratePointer(-1, 0).x).toBeCloseTo(-slow.x, 6);

    // The gain grows with the distance: a 120px flick covers most of a
    // 1280px-wide desktop in one frame.
    const flick = acceleratePointer(120, 0);
    expect(flick.x).toBeGreaterThan(640);
    expect(flick.y).toBe(0);
    expect(acceleratePointer(60, 80).y / acceleratePointer(60, 80).x).toBeCloseTo(80 / 60, 6);

    // Magnitude is monotonic with distance until the acceleration ceiling.
    let previous = 0;
    for (const distance of [2, 5, 12, 25, 50, 80, 120, 200]) {
      const moved = acceleratePointer(distance, 0);
      expect(moved.x).toBeGreaterThan(previous);
      previous = moved.x;
    }
  });

  it("never returns NaN for unusable input", () => {
    expect(acceleratePointer(Number.NaN, 10)).toEqual({ x: 0, y: 0 });
    expect(acceleratePointer(10, Number.POSITIVE_INFINITY)).toEqual({ x: 0, y: 0 });
    expect(acceleratePointer(10, 0, Number.NaN)).toEqual(acceleratePointer(10, 0));
    expect(acceleratePointer(10, 0, 0)).toEqual(acceleratePointer(10, 0));
    expect(acceleratePointer(10, 0, -5)).toEqual(acceleratePointer(10, 0));
  });

  it("normalizes acceleration to 60Hz so a 120Hz screen moves at the same speed", () => {
    // The same finger speed delivers half the delta in one 120Hz frame; two
    // 120Hz frames carry the same movement as one 60Hz frame.
    const frame60 = acceleratePointer(60, 0, POINTER_FRAME_MS);
    const frame120 = acceleratePointer(30, 0, POINTER_FRAME_MS / 2);
    expect(frame120.x * 2).toBeCloseTo(frame60.x, 9);
    expect(frame60.x).toBeCloseTo(acceleratePointer(60, 0).x, 9);
    // A slow frame interval reads the distance per frame as smaller, so the
    // gain returns toward 1:1 instead of overshooting.
    expect(acceleratePointer(60, 0, POINTER_FRAME_MS * 2).x).toBeLessThan(frame60.x);
  });
});

describe("local pan inertia", () => {
  it("ignores zero and imperceptibly slow releases", () => {
    expect(startInertia({ x: 0, y: 0 })).toEqual({ vx: 0, vy: 0, done: true });
    // 0.2 px/frame is below the 0.3 px/frame stop speed.
    const tiny = startInertia({ x: 0.2 / INERTIA_FRAME_MS, y: 0 });
    expect(tiny.done).toBe(true);
    expect(stepInertia(tiny, 16)).toEqual({ x: 0, y: 0, done: true });
    expect(startInertia({ x: Number.NaN, y: 0 }).done).toBe(true);
  });

  it("decays by the friction each frame, glides a light distance, and stops", () => {
    // 0.6 CSS px/ms is 10 px/frame: a moderate flick.
    const inertia = startInertia({ x: 0.6, y: 0 });
    expect(inertia.done).toBe(false);
    const first = stepInertia(inertia, INERTIA_FRAME_MS);
    // One frame decays the velocity by exactly 0.90 and moves about one
    // frame's worth of the decaying speed.
    expect(inertia.vx).toBeCloseTo(0.6 * INERTIA_FRICTION, 9);
    expect(first.x).toBeGreaterThan(8);
    expect(first.x).toBeLessThan(10);
    expect(first.done).toBe(false);

    const second = stepInertia(inertia, INERTIA_FRAME_MS);
    expect(second.x / first.x).toBeCloseTo(INERTIA_FRICTION, 6);
    expect(second.done).toBe(false);

    let total = first.x + second.x;
    let steps = 2;
    let last = second;
    while (!last.done && steps < 200) {
      last = stepInertia(inertia, INERTIA_FRAME_MS);
      total += last.x;
      steps += 1;
    }
    expect(last.done).toBe(true);
    expect(steps).toBeLessThan(100);
    // The glide is light: it starts at 0.6 px/ms and the continuous total
    // stays under a tenth of a page instead of flying across the screen.
    expect(total).toBeGreaterThan(80);
    expect(total).toBeLessThan(110);
    // Once done, later frames move nothing.
    expect(stepInertia(inertia, 16)).toEqual({ x: 0, y: 0, done: true });
  });

  it("moves both axes and ignores a negative or zero interval", () => {
    const inertia = startInertia({ x: 0.4, y: -0.8 });
    expect(stepInertia(inertia, 0)).toEqual({ x: 0, y: 0, done: false });
    expect(stepInertia(inertia, -5)).toEqual({ x: 0, y: 0, done: false });
    const step = stepInertia(inertia, INERTIA_FRAME_MS);
    expect(step.x).toBeGreaterThan(0);
    expect(step.y).toBeLessThan(0);
    expect(step.y / step.x).toBeCloseTo(-2, 6);
  });
});

describe("edge auto-pan", () => {
  const viewport = { width: 1000, height: 800 };

  it("does nothing in the center or just inside the band", () => {
    expect(edgePanVelocity({ x: 500, y: 400 }, viewport)).toEqual({ x: 0, y: 0 });
    expect(edgePanVelocity({ x: 120, y: 400 }, viewport)).toEqual({ x: 0, y: 0 });
    expect(edgePanVelocity({ x: 500, y: 96 }, viewport)).toEqual({ x: 0, y: 0 });
  });

  it("pushes outward, harder closer to each edge, and never past the cap", () => {
    const nearRight = edgePanVelocity({ x: 900, y: 400 }, viewport);
    const right = edgePanVelocity({ x: 990, y: 400 }, viewport);
    expect(nearRight.x).toBeGreaterThan(0);
    expect(right.x).toBeGreaterThan(nearRight.x);
    expect(right.y).toBe(0);
    expect(edgePanVelocity({ x: 10, y: 400 }, viewport).x).toBeLessThan(0);
    expect(edgePanVelocity({ x: 500, y: 790 }, viewport).y).toBeGreaterThan(0);
    expect(edgePanVelocity({ x: 500, y: 10 }, viewport).y).toBeLessThan(0);

    const fast = edgePanVelocity({ x: 1000, y: 800 }, viewport, 0.12, 120);
    expect(fast.x).toBeGreaterThan(0);
    expect(fast.y).toBeGreaterThan(0);
    expect(Math.hypot(fast.x, fast.y)).toBeLessThanOrEqual(120 + 1e-9);
    // The default cap is the documented max speed.
    const corner = edgePanVelocity({ x: 0, y: 0 }, viewport);
    expect(Math.hypot(corner.x, corner.y)).toBeCloseTo(EDGE_PAN_MAX_SPEED, 6);
  });

  it("handles a tiny viewport and ignores invalid geometry", () => {
    const tiny = { width: 20, height: 10 };
    // The center is outside both 12% bands even on a tiny frame.
    expect(edgePanVelocity({ x: 10, y: 5 }, tiny)).toEqual({ x: 0, y: 0 });
    const top = edgePanVelocity({ x: 10, y: 0 }, tiny);
    expect(top.x).toBe(0);
    expect(top.y).toBeLessThan(0);
    expect(edgePanVelocity({ x: 0, y: 0 }, { width: 0, height: 10 })).toEqual({ x: 0, y: 0 });
    expect(edgePanVelocity({ x: Number.NaN, y: 0 }, viewport)).toEqual({ x: 0, y: 0 });
    expect(edgePanVelocity({ x: 0, y: 0 }, viewport, 0, 100)).toEqual({ x: 0, y: 0 });
    expect(edgePanVelocity({ x: 0, y: 0 }, viewport, 0.12, 0)).toEqual({ x: 0, y: 0 });
  });
});
