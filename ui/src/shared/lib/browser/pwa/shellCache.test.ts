import { afterEach, describe, expect, it, vi } from "vitest";
import { clearPwaShellCache, SHELL_CACHE_PREFIX } from "./shellCache";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("clearing the cached PWA shell", () => {
  it("drops the shell and manifest from every worker cache and nothing else", async () => {
    const removed: Record<string, string[]> = {
      "neha-shell-v10": [],
      "neha-shell-v3": [],
      "other-cache": [],
    };
    const open = vi.fn(async (name: string) => ({
      delete: async (key: string) => {
        removed[name]?.push(key);
        return true;
      },
    }));
    vi.stubGlobal("caches", { keys: async () => Object.keys(removed), open });

    await clearPwaShellCache();

    expect(SHELL_CACHE_PREFIX).toBe("neha-shell-");
    expect(removed["neha-shell-v10"]).toEqual(["/", "/manifest.webmanifest"]);
    expect(removed["neha-shell-v3"]).toEqual(["/", "/manifest.webmanifest"]);
    expect(removed["other-cache"]).toEqual([]);
    expect(open).not.toHaveBeenCalledWith("other-cache");
  });

  it("is silent without the Cache API or when a cache refuses", async () => {
    vi.stubGlobal("caches", undefined);
    await expect(clearPwaShellCache()).resolves.toBeUndefined();

    vi.stubGlobal("caches", {
      keys: async () => ["neha-shell-v10"],
      open: async () => {
        throw new Error("denied");
      },
    });
    await expect(clearPwaShellCache()).resolves.toBeUndefined();
  });
});
