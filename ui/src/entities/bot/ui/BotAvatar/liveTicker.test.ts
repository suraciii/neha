import { afterEach, describe, expect, it, vi } from "vitest";

import { subscribe, wakeAfter } from "./liveTicker";

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("the shared live ticker", () => {
  it("runs every subscriber from one frame and stops after the last", () => {
    const frames: FrameRequestCallback[] = [];
    const request = vi.fn((callback: FrameRequestCallback) => {
      frames.push(callback);
      return frames.length;
    });
    const cancel = vi.fn();
    vi.stubGlobal("requestAnimationFrame", request);
    vi.stubGlobal("cancelAnimationFrame", cancel);
    const first = vi.fn();
    const second = vi.fn();

    const stopFirst = subscribe(first);
    const stopSecond = subscribe(second);
    expect(request).toHaveBeenCalledTimes(1);

    frames.shift()?.(16);
    expect(first).toHaveBeenCalledWith(16);
    expect(second).toHaveBeenCalledWith(16);
    expect(request).toHaveBeenCalledTimes(2);

    stopFirst();
    frames.shift()?.(32);
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenCalledTimes(2);

    stopSecond();
    expect(cancel).toHaveBeenCalledTimes(1);
    expect(request).toHaveBeenCalledTimes(3);
  });

  it("shares one wake and one frame across roster-work instances, then leaves nothing behind", () => {
    vi.spyOn(performance, "now").mockReturnValue(1000);
    const frames = new Map<number, FrameRequestCallback>();
    const timers = new Map<number, () => void>();
    let nextId = 1;
    const request = vi.fn((callback: FrameRequestCallback) => {
      const id = nextId++;
      frames.set(id, callback);
      return id;
    });
    const cancel = vi.fn((id: number) => {
      frames.delete(id);
    });
    const schedule = vi.fn((callback: () => void) => {
      const id = nextId++;
      timers.set(id, callback);
      return id as unknown as ReturnType<typeof setTimeout>;
    });
    const clear = vi.fn((id?: unknown) => {
      if (typeof id === "number") timers.delete(id);
    });
    vi.stubGlobal("requestAnimationFrame", request);
    vi.stubGlobal("cancelAnimationFrame", cancel);
    vi.stubGlobal("setTimeout", schedule);
    vi.stubGlobal("clearTimeout", clear);

    const tickOne = vi.fn();
    const tickTwo = vi.fn();
    const releases: Array<() => void> = [];
    const stopWakeOne = wakeAfter(300, () => {
      releases.push(subscribe(tickOne));
    });
    const stopWakeTwo = wakeAfter(300, () => {
      releases.push(subscribe(tickTwo));
    });
    // Two instances share one wake timer and have not requested a frame yet.
    expect(schedule).toHaveBeenCalledTimes(1);
    expect(request).not.toHaveBeenCalled();

    const wake = [...timers.values()][0];
    timers.clear();
    wake?.();
    expect(request).toHaveBeenCalledTimes(1);
    expect(frames.size).toBe(1);
    const frame = [...frames.values()][0];
    frames.clear();
    frame?.(1316);
    expect(tickOne).toHaveBeenCalledWith(1316);
    expect(tickTwo).toHaveBeenCalledWith(1316);
    expect(frames.size).toBe(1);

    // Releasing the last frame subscriber cancels the pending frame.
    for (const release of releases) release();
    expect(cancel).toHaveBeenCalledTimes(1);
    expect(frames.size).toBe(0);
    stopWakeOne();
    stopWakeTwo();

    // Releasing the earliest wake reschedules the remaining one; releasing
    // the last clears the shared timer completely.
    const releaseFirst = wakeAfter(100, () => undefined);
    const releaseSecond = wakeAfter(500, () => undefined);
    expect(schedule).toHaveBeenCalledTimes(2);
    expect(timers.size).toBe(1);
    releaseFirst();
    expect(clear).toHaveBeenCalledTimes(1);
    expect(schedule).toHaveBeenCalledTimes(3);
    expect(timers.size).toBe(1);
    releaseSecond();
    expect(clear).toHaveBeenCalledTimes(2);
    expect(timers.size).toBe(0);
    expect(frames.size).toBe(0);
  });
});
