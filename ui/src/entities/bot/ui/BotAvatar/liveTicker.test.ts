import { afterEach, describe, expect, it, vi } from "vitest";

import { subscribe } from "./liveTicker";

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
});
