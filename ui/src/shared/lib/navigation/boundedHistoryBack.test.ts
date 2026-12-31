import { afterEach, describe, expect, it, vi } from "vitest";
import { HISTORY_BACK_TIMEOUT_MS, stepHistoryBackBounded } from "./boundedHistoryBack";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("stepHistoryBackBounded", () => {
  it("invokes onFallback after the timeout when popstate never arrives", () => {
    vi.useFakeTimers();
    const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
    const onFallback = vi.fn();
    const onPopState = vi.fn();

    stepHistoryBackBounded(onFallback, { onPopState });
    expect(back).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(HISTORY_BACK_TIMEOUT_MS - 1);
    expect(onFallback).not.toHaveBeenCalled();

    vi.advanceTimersByTime(1);
    expect(onFallback).toHaveBeenCalledTimes(1);
    expect(onPopState).not.toHaveBeenCalled();

    // A late popstate after fallback must not fire onPopState.
    window.dispatchEvent(new PopStateEvent("popstate"));
    expect(onPopState).not.toHaveBeenCalled();
  });

  it("cancels the fallback timer and calls onPopState when popstate arrives first", () => {
    vi.useFakeTimers();
    vi.spyOn(window.history, "back").mockImplementation(() => {});
    const onFallback = vi.fn();
    const onPopState = vi.fn();

    stepHistoryBackBounded(onFallback, { onPopState });
    window.dispatchEvent(new PopStateEvent("popstate"));
    expect(onPopState).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);

    vi.advanceTimersByTime(HISTORY_BACK_TIMEOUT_MS);
    expect(onFallback).not.toHaveBeenCalled();
  });

  it("stops both fallback and popstate callbacks when cancelled", () => {
    vi.useFakeTimers();
    vi.spyOn(window.history, "back").mockImplementation(() => {});
    const onFallback = vi.fn();
    const onPopState = vi.fn();

    const handle = stepHistoryBackBounded(onFallback, { onPopState });
    handle.cancel();
    expect(vi.getTimerCount()).toBe(0);

    window.dispatchEvent(new PopStateEvent("popstate"));
    vi.advanceTimersByTime(HISTORY_BACK_TIMEOUT_MS);
    expect(onFallback).not.toHaveBeenCalled();
    expect(onPopState).not.toHaveBeenCalled();
  });
});
