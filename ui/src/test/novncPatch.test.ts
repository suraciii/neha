// The noVNC patch and the build gate that keeps its deadlock from returning.
import { afterEach, describe, expect, it, vi } from "vitest";
import { topLevelAwaitOffsets } from "../../scripts/no-top-level-await.mjs";

describe("the built module top-level await gate", () => {
  it("flags a top-level await and ignores awaits inside functions or strings", () => {
    expect(topLevelAwaitOffsets("const ready = await load();", "await.js")).toHaveLength(1);
    expect(topLevelAwaitOffsets("if (ready) { await load(); }", "if.js")).toHaveLength(1);
    expect(topLevelAwaitOffsets("async function f() { await load(); }", "fn.js")).toEqual([]);
    expect(topLevelAwaitOffsets("const f = async () => { await load(); };", "arrow.js")).toEqual(
      [],
    );
    expect(
      topLevelAwaitOffsets("export default async function () { await load(); }", "def.js"),
    ).toEqual([]);
    expect(topLevelAwaitOffsets('const text = "await load()";', "text.js")).toEqual([]);
  });
});

describe("the patched noVNC module", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    Reflect.deleteProperty(window, "VideoDecoder");
    vi.resetModules();
  });

  it("imports without calling a VideoDecoder whose promises never settle", async () => {
    const calls = vi.fn();
    Object.defineProperty(window, "VideoDecoder", {
      configurable: true,
      value: class NeverSettles {
        static isConfigSupported() {
          calls();
          return new Promise(() => {});
        }
        constructor() {
          calls();
        }
        configure() {}
        decode() {}
        flush() {
          calls();
          return new Promise(() => {});
        }
        close() {}
      },
    });
    vi.resetModules();
    let watchdog: ReturnType<typeof setTimeout> | undefined;
    const imported = await Promise.race([
      import("@novnc/novnc"),
      new Promise<never>((_, reject) => {
        watchdog = setTimeout(
          () => reject(new Error("noVNC module evaluation did not finish")),
          10_000,
        );
      }),
    ]).finally(() => {
      if (watchdog !== undefined) clearTimeout(watchdog);
    });
    expect(imported).toBeTruthy();
    expect(calls).not.toHaveBeenCalled();
  });
});
