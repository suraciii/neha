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
    expect(vi.getTimerCount()).toBe(0);
  });

  it("shares one clock and timer, keeps ticking while one subscriber remains, and cleans up", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2027-01-01T10:00:00.000Z"));
    let nowA!: () => number;
    let nowB!: () => number;
    let disposeA!: () => void;
    let disposeB!: () => void;
    createRoot((cleanup) => {
      disposeA = cleanup;
      nowA = createNowTicker(30_000);
    });
    createRoot((cleanup) => {
      disposeB = cleanup;
      nowB = createNowTicker(30_000);
    });
    expect(vi.getTimerCount()).toBe(1);
    expect(nowA()).toBe(Date.parse("2027-01-01T10:00:00.000Z"));
    expect(nowB()).toBe(Date.parse("2027-01-01T10:00:00.000Z"));
    vi.advanceTimersByTime(30_000);
    flush();
    expect(nowA()).toBe(Date.parse("2027-01-01T10:00:30.000Z"));
    expect(nowB()).toBe(Date.parse("2027-01-01T10:00:30.000Z"));
    disposeA();
    expect(vi.getTimerCount()).toBe(1);
    vi.advanceTimersByTime(30_000);
    flush();
    expect(nowB()).toBe(Date.parse("2027-01-01T10:01:00.000Z"));
    disposeB();
    expect(vi.getTimerCount()).toBe(0);
    vi.setSystemTime(new Date("2027-01-01T10:06:00.000Z"));
    document.dispatchEvent(new Event("visibilitychange"));
    window.dispatchEvent(new Event("focus"));
    flush();
    expect(nowB()).toBe(Date.parse("2027-01-01T10:01:00.000Z"));

    let nowC!: () => number;
    let disposeC!: () => void;
    vi.setSystemTime(new Date("2027-01-01T10:05:00.000Z"));
    createRoot((cleanup) => {
      disposeC = cleanup;
      nowC = createNowTicker(30_000);
    });
    expect(vi.getTimerCount()).toBe(1);
    expect(nowC()).toBe(Date.parse("2027-01-01T10:05:00.000Z"));
    disposeC();
    expect(vi.getTimerCount()).toBe(0);
  });
});
