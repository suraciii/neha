import { createRoot, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createResendCooldown, type ResendCooldown, TICK_MILLIS } from "./cooldown";

describe("resend cooldown", () => {
  let dispose: (() => void) | undefined;

  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    dispose?.();
    dispose = undefined;
    vi.useRealTimers();
  });

  function mount(seconds = 60): ResendCooldown {
    let cooldown!: ResendCooldown;
    dispose = createRoot((disposeRoot) => {
      cooldown = createResendCooldown(seconds);
      return disposeRoot;
    });
    return cooldown;
  }

  /** Advances the fake clock and settles the signal writes it made. */
  function advance(milliseconds: number) {
    vi.advanceTimersByTime(milliseconds);
    flush();
  }

  it("counts down from the full window and stops at zero", () => {
    const cooldown = mount();
    expect(cooldown.remaining()).toBe(0);
    expect(cooldown.active()).toBe(false);

    flush(() => cooldown.start());
    expect(cooldown.remaining()).toBe(60);
    expect(cooldown.active()).toBe(true);

    advance(1_000);
    expect(cooldown.remaining()).toBe(59);

    advance(29_000);
    expect(cooldown.remaining()).toBe(30);

    advance(30_000);
    expect(cooldown.remaining()).toBe(0);
    expect(cooldown.active()).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("replaces a running window, and reset clears it at once", () => {
    const cooldown = mount();
    flush(() => cooldown.start());
    advance(30_000);
    expect(cooldown.remaining()).toBe(30);

    flush(() => cooldown.start());
    expect(cooldown.remaining()).toBe(60);
    expect(vi.getTimerCount()).toBe(1);

    advance(30_000);
    expect(cooldown.remaining()).toBe(30);

    flush(() => cooldown.reset());
    expect(cooldown.remaining()).toBe(0);
    expect(cooldown.active()).toBe(false);
    expect(vi.getTimerCount()).toBe(0);

    advance(30_000);
    expect(cooldown.remaining()).toBe(0);
  });

  it("measures a wall-clock window even when no tick ran in between", () => {
    const cooldown = mount();
    flush(() => cooldown.start());
    expect(cooldown.remaining()).toBe(60);

    // A background tab throttles timers: the clock moves but no callback runs.
    vi.setSystemTime(Date.now() + 61_000);
    advance(TICK_MILLIS);

    expect(cooldown.remaining()).toBe(0);
    expect(cooldown.active()).toBe(false);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("clears its interval when its owner is disposed", () => {
    const cooldown = mount();
    flush(() => cooldown.start());
    expect(vi.getTimerCount()).toBe(1);

    dispose?.();
    dispose = undefined;
    expect(vi.getTimerCount()).toBe(0);

    advance(60_000);
    expect(cooldown.remaining()).toBe(60);
  });
});
