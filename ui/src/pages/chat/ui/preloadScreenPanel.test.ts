// The Screen panel's chunk is warmed long before it is needed. The tests stand
// in for that chunk, so the one-load rule, the swallowed failure, and the idle
// schedule are checked without a browser or a network.
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Bot, Computer } from "@/shared/api";
import {
  loadScreenPanel,
  preloadScreenPanel,
  preloadScreenPanelWhenIdle,
  screenAvailable,
} from "./preloadScreenPanel";

// Counts how many times a fresh chunk mock is imported: the warm-up's default
// loader is not an injected function, so the chunk import is what a test can
// observe the idle callback causing.
const screenChunk = vi.hoisted(() => ({ loads: 0 }));

vi.mock("./ScreenPanel", () => ({ default: () => null }));

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("the Screen panel's chunk", () => {
  it("loads once and shares that one promise with every caller", async () => {
    const first = loadScreenPanel();
    const second = loadScreenPanel();
    // A warm-up and the press that follows it are one download, not two.
    expect(second).toBe(first);
    await expect(first).resolves.toHaveProperty("default");
  });

  it("swallows a failed warm-up so only an open reports it", async () => {
    const failure = new Error("the screen chunk failed");
    const load = vi.fn(() => Promise.reject(failure));
    // A warm-up is silent: it neither throws at the reader nor holds a turn.
    expect(() => preloadScreenPanel(load)).not.toThrow();
    await Promise.resolve();
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("warms up once the browser is idle, on the fallback timer without one", async () => {
    vi.useFakeTimers();
    const warm = vi.fn();
    // jsdom has no requestIdleCallback, so this browser waits the timer.
    const cancel = preloadScreenPanelWhenIdle(warm);
    await vi.advanceTimersByTimeAsync(1499);
    expect(warm).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(warm).toHaveBeenCalledTimes(1);
    // A timer calls its task with no argument; the fallback keeps it that way.
    expect(warm).toHaveBeenCalledWith();
    cancel();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("uses the browser's idle callback where it offers one", () => {
    const warm = vi.fn();
    let scheduled: ((deadline: IdleDeadline) => void) | undefined;
    const cancelIdle = vi.fn();
    Object.defineProperty(window, "requestIdleCallback", {
      configurable: true,
      value: (callback: (deadline: IdleDeadline) => void) => {
        scheduled = callback;
        return 9;
      },
    });
    Object.defineProperty(window, "cancelIdleCallback", {
      configurable: true,
      value: cancelIdle,
    });
    try {
      const cancel = preloadScreenPanelWhenIdle(warm);
      expect(warm).not.toHaveBeenCalled();
      // A browser calls an idle callback with its deadline. The warm-up takes
      // no argument, so passing the deadline on is the regression under test.
      scheduled?.({ didTimeout: false, timeRemaining: () => 0 });
      expect(warm).toHaveBeenCalledTimes(1);
      expect(warm).toHaveBeenCalledWith();
      cancel();
      expect(cancelIdle).toHaveBeenCalledWith(9);
    } finally {
      Reflect.deleteProperty(window, "requestIdleCallback");
      Reflect.deleteProperty(window, "cancelIdleCallback");
    }
  });

  it("warms the default loader from an idle deadline without throwing", async () => {
    // A fresh module gives the default warm-up an unloaded chunk to load. The
    // file's own mock factory ran on the first import, so this import gets a
    // fresh one that counts.
    vi.resetModules();
    vi.doMock("./ScreenPanel", () => {
      screenChunk.loads += 1;
      return { default: () => null };
    });
    const fresh = await import("./preloadScreenPanel");
    const loadsBefore = screenChunk.loads;
    let scheduled: ((deadline: IdleDeadline) => void) | undefined;
    Object.defineProperty(window, "requestIdleCallback", {
      configurable: true,
      value: (callback: (deadline: IdleDeadline) => void) => {
        scheduled = callback;
        return 4;
      },
    });
    try {
      const cancel = fresh.preloadScreenPanelWhenIdle();
      // The default warm-up takes a loader with a default, so an IdleDeadline
      // becoming its first argument used to throw `load is not a function`.
      expect(() => scheduled?.({ didTimeout: false, timeRemaining: () => 0 })).not.toThrow();
      await vi.waitFor(() => expect(screenChunk.loads).toBe(loadsBefore + 1));
      cancel();
    } finally {
      Reflect.deleteProperty(window, "requestIdleCallback");
    }
  });

  it("suppresses preload reload during a speculative warm-up, upgrades when opened, and resets on missing default", async () => {
    vi.resetModules();
    let rejectWarm!: (error: Error) => void;
    let importCount = 0;
    vi.doMock("./ScreenPanel", () => {
      importCount += 1;
      if (importCount === 1) {
        return new Promise<{ default: () => null }>((_, reject) => {
          rejectWarm = reject;
        });
      }
      if (importCount === 2) {
        return {};
      }
      return { default: () => null };
    });
    const { installPreloadReload } = await import("@/shared/lib/browser/pwa/shellReload");
    const fresh = await import("./preloadScreenPanel");
    const reload = vi.fn();
    let listener: ((event: Event) => void) | undefined;
    const store = new Map<string, string>();
    const target = {
      addEventListener: (_type: string, handler: (event: Event) => void) => {
        listener = handler;
      },
      location: { reload },
      navigator: { onLine: true },
      document: { documentElement: { classList: { contains: () => false } } },
      sessionStorage: {
        getItem: (key: string) => store.get(key) ?? null,
        setItem: (key: string, value: string) => {
          store.set(key, value);
        },
        removeItem: (key: string) => {
          store.delete(key);
        },
      },
    } as unknown as Window;
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response('<!doctype html><div id="root"></div><script src="/assets/index.js"></script>', {
        status: 200,
        headers: { "content-type": "text/html" },
      }),
    );
    installPreloadReload(target);
    try {
      const fire = () => {
        const event = { preventDefault: vi.fn() } as unknown as Event;
        listener?.(event);
        return event;
      };

      // Speculative warm-up holds suppression on the shared load promise.
      fresh.preloadScreenPanel();
      const suppressed = fire();
      await Promise.resolve();
      expect(suppressed.preventDefault).not.toHaveBeenCalled();
      expect(reload).not.toHaveBeenCalled();

      // Explicit user open upgrades the in-flight shared load to non-speculative.
      const userOpen = fresh.loadScreenPanel();
      const recovered = fire();
      expect(recovered.preventDefault).toHaveBeenCalledTimes(1);
      await vi.waitFor(() => expect(reload).toHaveBeenCalledTimes(1));
      rejectWarm(new Error("chunk gone"));
      await expect(userOpen).rejects.toThrow();

      // A chunk resolving without a default export clears the cached promise so
      // a retry on the SAME module instance runs again and succeeds.
      vi.resetModules();
      let defaultReads = 0;
      vi.doMock("./ScreenPanel", () => ({
        get default() {
          defaultReads += 1;
          return defaultReads === 1 ? undefined : () => null;
        },
      }));
      const freshAfterFail = await import("./preloadScreenPanel");
      await expect(freshAfterFail.loadScreenPanel()).rejects.toThrow(
        "The screen panel chunk did not load.",
      );
      await expect(freshAfterFail.loadScreenPanel()).resolves.toHaveProperty("default");
      expect(defaultReads).toBeGreaterThanOrEqual(2);
    } finally {
      fetchSpy.mockRestore();
      vi.doUnmock("./ScreenPanel");
    }
  });
});

describe("when this client may open a screen", () => {
  const bot = { id: "b1", owner: "u1" } as unknown as Bot;
  const hosted = { kind: "hosted", screen: true, online: true } as unknown as Computer;
  const local = {
    id: "p1",
    owner: "u1",
    kind: "local",
    screen: true,
    online: true,
    supports_local_viewing: true,
  } as unknown as Computer;

  it("offers a Hosted Computer's screen and a remote Local screen it may watch", () => {
    expect(screenAvailable(hosted, bot, "u1", null)).toBe(true);
    expect(screenAvailable(local, bot, "u1", null)).toBe(true);
  });

  it("keeps the Computer paired to this device, and an unavailable screen, closed", () => {
    // This device's own screen stays on this device: no viewer and no chunk.
    expect(screenAvailable(local, bot, "u1", "p1")).toBe(false);
    expect(screenAvailable({ ...hosted, screen: false }, bot, "u1", null)).toBe(false);
    expect(screenAvailable({ ...local, supports_local_viewing: false }, bot, "u1", null)).toBe(
      false,
    );
    expect(screenAvailable({ ...local, online: false }, bot, "u1", null)).toBe(false);
    expect(screenAvailable(local, { ...bot, owner: "u2" }, "u1", null)).toBe(false);
  });
});
