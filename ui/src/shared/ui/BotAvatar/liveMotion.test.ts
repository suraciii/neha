import { describe, expect, it } from "vitest";

import { hashSeed, liveFrame } from "./liveMotion";

describe("the live avatar motion", () => {
  it("samples the official clips into distinct finite state frames", () => {
    const states = ["idle", "working", "waiting", "blocked", "thinking", "done", "unread"] as const;
    const frames = states.map((state) => liveFrame(state, 1.2, 7));
    expect(new Set(frames.map((frame) => JSON.stringify(frame))).size).toBeGreaterThan(1);
    for (const frame of frames) {
      for (const value of Object.values(frame)) expect(Number.isFinite(value)).toBe(true);
    }
    expect(liveFrame("idle", 0, 7)).not.toEqual(liveFrame("idle", 1, 7));
    expect(liveFrame("blocked", 0.8, 7).lid).toBeLessThan(1);
  });

  it("turns the eyes toward the pointer and stills for reduced motion", () => {
    const centred = liveFrame("idle", 0.4, 7);
    const right = liveFrame("idle", 0.4, 7, { x: 1, y: 0 });
    expect(right.eyeX).toBeGreaterThan(centred.eyeX);
    expect(liveFrame("working", 0.4, 7, { x: 1, y: 1 }, true)).toEqual({
      yaw: 0,
      pitch: 0,
      roll: 0,
      rotate: 0,
      scaleX: 1,
      scaleY: 1,
      dx: 0,
      dy: 0,
      eyeX: 0,
      eyeY: 0,
      lid: 1,
    });
  });

  it("keeps a name's seed stable across calls", () => {
    expect(hashSeed("Ada")).toBe(hashSeed("Ada"));
    expect(hashSeed("Ada")).not.toBe(hashSeed("Lark"));
  });
});
