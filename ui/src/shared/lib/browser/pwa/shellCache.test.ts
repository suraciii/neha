import { afterEach, describe, expect, it, vi } from "vitest";
import { browserLocation } from "@/shared/lib/navigation";
import {
  clearPwaShellCache,
  resetPwaShellAfterSignedOut,
  SHELL_CACHE_PREFIX,
  syncPwaSpaceName,
} from "./shellCache";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  sessionStorage.clear();
  document.querySelectorAll('meta[name="apple-mobile-web-app-title"]').forEach((element) => {
    element.remove();
  });
  history.replaceState(null, "", "/");
});

function spaceNameMeta(content: string): HTMLMetaElement {
  const meta = document.createElement("meta");
  meta.name = "apple-mobile-web-app-title";
  meta.content = content;
  document.head.append(meta);
  return meta;
}

function stubShellCache(deleted: string[]) {
  vi.stubGlobal("caches", {
    keys: async () => [SHELL_CACHE_PREFIX + "v10"],
    open: async () => ({
      delete: async (key: string) => {
        deleted.push(key);
        return true;
      },
    }),
  });
}

describe("clearing the cached PWA shell", () => {
  it("drops the shell and manifest from every worker cache and nothing else", async () => {
    const removed: Record<string, string[]> = {
      "neha-shell-v10": [],
      "neha-shell-v3": [],
      "other-cache": [],
    };
    const queries: (CacheQueryOptions | undefined)[] = [];
    const open = vi.fn(async (name: string) => ({
      delete: async (key: string, options?: CacheQueryOptions) => {
        removed[name]?.push(key);
        queries.push(options);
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
    expect(queries).toHaveLength(4);
    expect(queries.every((options) => options?.ignoreVary === true)).toBe(true);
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

  it("updates an open document's Home Screen title and skips one without the meta", () => {
    const meta = spaceNameMeta("Old name");

    syncPwaSpaceName("Studio & Mac");

    expect(meta.getAttribute("content")).toBe("Studio & Mac");
    meta.remove();
    expect(() => syncPwaSpaceName("Neha")).not.toThrow();
  });

  it("reloads once from a cached signed-in shell after the session ended", async () => {
    history.replaceState(null, "", "/chats?tab=boards#thread");
    const meta = spaceNameMeta("Studio & Mac");
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const deleted: string[] = [];
    stubShellCache(deleted);
    const now = vi.spyOn(Date, "now").mockReturnValue(1_000);

    await expect(resetPwaShellAfterSignedOut()).resolves.toBe(true);

    expect(replace).toHaveBeenCalledWith("/chats?tab=boards#thread");
    expect(deleted).toContain("/");
    expect(deleted).toContain("/manifest.webmanifest");

    // The mocked reload leaves the stale document in place. Another answer in
    // the same window must not loop: it settles the open title instead.
    replace.mockClear();
    await expect(resetPwaShellAfterSignedOut()).resolves.toBe(false);
    expect(replace).not.toHaveBeenCalled();
    expect(meta.getAttribute("content")).toBe("Neha");

    // A later stale shell can try the reload again after the window passes.
    meta.setAttribute("content", "Studio & Mac");
    now.mockReturnValue(11_001);
    replace.mockClear();
    await expect(resetPwaShellAfterSignedOut()).resolves.toBe(true);
    expect(replace).toHaveBeenCalledTimes(1);
  });

  it("keeps a signed-out page in place and only drops its cache", async () => {
    spaceNameMeta("Neha");
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    const deleted: string[] = [];
    stubShellCache(deleted);

    await expect(resetPwaShellAfterSignedOut()).resolves.toBe(false);

    expect(replace).not.toHaveBeenCalled();
    expect(deleted).toEqual(["/", "/manifest.webmanifest"]);
  });

  it("settles the open title instead of reloading when tab storage is denied", async () => {
    const meta = spaceNameMeta("Studio & Mac");
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    stubShellCache([]);
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("denied");
    });

    await expect(resetPwaShellAfterSignedOut()).resolves.toBe(false);

    expect(replace).not.toHaveBeenCalled();
    expect(meta.getAttribute("content")).toBe("Neha");
  });
});
