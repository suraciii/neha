import { createRoot, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createNowTicker } from "./nowTicker";

afterEach(() => {
  vi.useRealTimers();
});

describe("the shared now ticker", () => {
  it("ticks on the interval and refreshes on visibility and focus", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2027-01-01T10:00:00.000Z"));
    let now!: () => number;
    let dispose!: () => void;
    createRoot((cleanup) => {
      dispose = cleanup;
      now = createNowTicker(30_000);
    });
    expect(now()).toBe(Date.parse("2027-01-01T10:00:00.000Z"));
    vi.advanceTimersByTime(30_000);
    flush();
    expect(now()).toBe(Date.parse("2027-01-01T10:00:30.000Z"));
    vi.setSystemTime(new Date("2027-01-01T10:05:00.000Z"));
    document.dispatchEvent(new Event("visibilitychange"));
    flush();
    expect(now()).toBe(Date.parse("2027-01-01T10:05:00.000Z"));
    vi.setSystemTime(new Date("2027-01-01T10:06:00.000Z"));
    window.dispatchEvent(new Event("focus"));
    flush();
    expect(now()).toBe(Date.parse("2027-01-01T10:06:00.000Z"));
    dispose();
  });
});
