import { afterEach, describe, expect, it, vi } from "vitest";
import { CURSOR_KEY } from "../session/cursor";
import {
  holdSpeculativePreload,
  installPreloadReload,
  reloadToCurrentShell,
  resetAndReloadApp,
  restoreShellRoute,
  tryAutoReloadCompatibleShell,
  tryAutoReloadOutdatedShell,
} from "./shellReload";

// The entry point the recovery route serves, as far as the page checks it.
function shell(): Response {
  return new Response(
    '<!doctype html><html><head><script type="module" src="/assets/index-abc.js"></script></head><body><div id="root"></div></body></html>',
    { headers: { "content-type": "text/html; charset=utf-8" } },
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
  sessionStorage.clear();
  document.documentElement.className = "";
  history.replaceState({}, "", "/");
});

// The reachability probe, cache purge, and recovery it gates are async; let
// their promises settle without waiting on real timers.
async function settle(): Promise<void> {
  for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
}

// A window that records the preload handler, its reloads, and the latch it
// writes, so the guard can be exercised without navigating jsdom.
function preloadTarget(
  options: {
    storage?: Pick<Storage, "getItem" | "setItem">;
    onLine?: boolean;
    pageClass?: "console-page" | "host-page";
  } = {},
) {
  let handler: ((event: Event) => void) | null = null;
  const reload = vi.fn();
  const target = {
    addEventListener: (type: string, listener: EventListener) => {
      if (type === "vite:preloadError") handler = listener as (event: Event) => void;
    },
    location: { reload },
    sessionStorage: options.storage ?? sessionStorage,
    navigator: { onLine: options.onLine ?? true },
    document: {
      documentElement: {
        classList: {
          contains: (name: string) => options.pageClass === name,
        },
      },
    },
  };
  return {
    target: target as unknown as Window,
    reload,
    fire() {
      const event = { preventDefault: vi.fn() };
      handler?.(event as unknown as Event);
      return event;
    },
  };
}

describe("reloading to the shell the Space serves", () => {
  it("verifies the recovery route and keeps the reader's route", async () => {
    history.replaceState({ chat: "c1" }, "", "/chats?x=1#y");
    const fetchMock = vi.fn(async () => shell());
    vi.stubGlobal("fetch", fetchMock);
    const navigate = vi.fn();

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(true);

    expect(fetchMock).toHaveBeenCalledWith("/api/shell", {
      cache: "no-store",
      credentials: "same-origin",
    });
    // The fragment stays out of the request line and is put back from the tab.
    expect(navigate).toHaveBeenCalledWith(`/api/shell?to=${encodeURIComponent("/chats?x=1")}`);
    history.replaceState(null, "", navigate.mock.calls[0]?.[0] ?? "/");
    restoreShellRoute();
    expect(`${location.pathname}${location.search}${location.hash}`).toBe("/chats?x=1#y");
    expect(history.state).toEqual({ chat: "c1" });
  });

  it("keeps the page when the recovery route fails", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("maintenance", { status: 503 })),
    );
    const navigate = vi.fn();

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(false);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("keeps the page when the answer has a root but no entry script", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response('<!doctype html><head></head><body><div id="root">Maintenance</div>', {
            headers: { "content-type": "text/html" },
          }),
      ),
    );
    const navigate = vi.fn();

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(false);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("keeps the page when the recovery answer is not the shell", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        async () =>
          new Response("<html><body>maintenance</body></html>", {
            headers: { "content-type": "text/html" },
          }),
      ),
    );
    const navigate = vi.fn();

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(false);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("keeps the page when the read throws", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new Error("offline");
      }),
    );
    const navigate = vi.fn();

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(false);
    expect(navigate).not.toHaveBeenCalled();
  });

  it("drops the worker's cached shell across matching cache prefixes before navigating", async () => {
    const order: string[] = [];
    const remove = vi.fn(async () => {
      order.push("delete");
      return true;
    });
    const keys = vi.fn(async () => ["neha-shell-v9", "other-cache"]);
    const open = vi.fn(async () => ({ delete: remove }));
    vi.stubGlobal("caches", { keys, open });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shell()),
    );
    const navigate = vi.fn(() => {
      order.push("navigate");
    });

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(true);

    expect(keys).toHaveBeenCalledTimes(1);
    expect(open).toHaveBeenCalledTimes(1);
    expect(open).toHaveBeenCalledWith("neha-shell-v9");
    expect(remove).toHaveBeenCalledWith("/");
    expect(navigate).toHaveBeenCalledWith(`/api/shell?to=${encodeURIComponent("/")}`);
    expect(order).toEqual(["delete", "navigate"]);
  });

  it("never creates an empty shell cache when none exists", async () => {
    const keys = vi.fn(async () => []);
    const open = vi.fn();
    vi.stubGlobal("caches", { keys, open });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shell()),
    );
    const navigate = vi.fn();

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(true);
    expect(open).not.toHaveBeenCalled();
    expect(navigate).toHaveBeenCalledTimes(1);
  });

  it("still navigates when the shell cache cannot be read", async () => {
    vi.stubGlobal("caches", {
      keys: vi.fn(async () => {
        throw new Error("cache denied");
      }),
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shell()),
    );
    const navigate = vi.fn();

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(true);
    expect(navigate).toHaveBeenCalledTimes(1);
  });
});

describe("the dynamic-import fallback", () => {
  it("reloads once when reachable and refuses a second reload inside the latch window", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
    const fetchMock = vi.fn(async () => shell());
    vi.stubGlobal("fetch", fetchMock);
    const { target, reload, fire } = preloadTarget();
    installPreloadReload(target);

    const first = fire();
    await settle();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(first.preventDefault).toHaveBeenCalled();
    // A Space page verifies the Space's own recovery route, not the Console.
    expect(fetchMock).toHaveBeenCalledWith("/api/shell", {
      cache: "no-store",
      credentials: "same-origin",
    });

    vi.advanceTimersByTime(9_999);
    fire();
    await settle();
    expect(reload).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(1);
    fire();
    await settle();
    expect(reload).toHaveBeenCalledTimes(2);
  });

  it("purges the worker's shell entry before the automatic reload", async () => {
    const order: string[] = [];
    let releaseDelete = () => {};
    const remove = vi.fn(() => {
      order.push("delete");
      return new Promise<boolean>((resolve) => {
        releaseDelete = () => {
          order.push("deleted");
          resolve(true);
        };
      });
    });
    const keys = vi.fn(async () => ["neha-shell-v9"]);
    const open = vi.fn(async () => ({ delete: remove }));
    vi.stubGlobal("caches", { keys, open });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shell()),
    );
    const { target, reload, fire } = preloadTarget();
    reload.mockImplementation(() => {
      order.push("reload");
    });
    installPreloadReload(target);

    fire();
    await settle();
    expect(open).toHaveBeenCalledWith("neha-shell-v9");
    expect(remove).toHaveBeenCalledWith("/");
    // The reload waits for the purge: a stale navigation fallback would reopen
    // the build that asked for the missing chunk.
    expect(reload).not.toHaveBeenCalled();

    releaseDelete();
    await settle();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(order).toEqual(["delete", "deleted", "reload"]);
  });

  it("still reloads once when the shell cache cannot be read", async () => {
    vi.stubGlobal("caches", {
      keys: vi.fn(async () => {
        throw new Error("cache denied");
      }),
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shell()),
    );
    const { target, reload, fire } = preloadTarget();
    installPreloadReload(target);

    fire();
    await settle();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("keeps the page and cached shell intact when offline", async () => {
    const fetchMock = vi.fn(async () => shell());
    const keys = vi.fn(async () => ["neha-shell-v8"]);
    const open = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    vi.stubGlobal("caches", { keys, open });
    const { target, reload, fire } = preloadTarget({ onLine: false });
    installPreloadReload(target);

    const event = fire();
    await settle();

    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(fetchMock).not.toHaveBeenCalled();
    expect(keys).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();
  });

  it("keeps the page, cached shell, and latch intact when the Space cannot be reached", async () => {
    const fetchMock = vi
      .fn<() => Promise<Response>>()
      .mockResolvedValueOnce(new Response("maintenance", { status: 503 }))
      .mockResolvedValueOnce(shell());
    const remove = vi.fn(async () => true);
    const keys = vi.fn(async () => ["neha-shell-v8"]);
    const open = vi.fn(async () => ({ delete: remove }));
    vi.stubGlobal("fetch", fetchMock);
    vi.stubGlobal("caches", { keys, open });
    const { target, reload, fire } = preloadTarget();
    installPreloadReload(target);

    // First failure while Space is unreachable: never purge cache, never reload.
    fire();
    await settle();
    expect(keys).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();

    // Once the Space is reachable again, the unconsumed latch still allows one reload.
    fire();
    await settle();
    expect(remove).toHaveBeenCalledWith("/");
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("ignores speculative chunk warm-up failures and recovers once a user-triggered load fails", async () => {
    const fetchMock = vi.fn(async () => shell());
    const keys = vi.fn(async () => ["neha-shell-v8"]);
    const open = vi.fn(async () => ({ delete: vi.fn(async () => true) }));
    vi.stubGlobal("fetch", fetchMock);
    vi.stubGlobal("caches", { keys, open });
    const { target, reload, fire } = preloadTarget();
    installPreloadReload(target);

    const release = holdSpeculativePreload();
    try {
      const speculative = fire();
      await settle();
      expect(speculative.preventDefault).not.toHaveBeenCalled();
      expect(fetchMock).not.toHaveBeenCalled();
      expect(open).not.toHaveBeenCalled();
      expect(reload).not.toHaveBeenCalled();
    } finally {
      release();
    }

    // After the speculative warm-up ends, a real user-triggered failure reloads once.
    const real = fire();
    await settle();
    expect(real.preventDefault).toHaveBeenCalled();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  // The Console page replaced the Host page; both marks must reach the Control
  // Plane's config probe and create no Space shell cache.
  it.each(["console-page", "host-page"] as const)(
    "probes the Host config on a %s page and creates no shell cache",
    async (pageClass) => {
      const fetchMock = vi.fn(async () => new Response("{}", { status: 200 }));
      const keys = vi.fn(async () => []);
      const open = vi.fn();
      vi.stubGlobal("fetch", fetchMock);
      vi.stubGlobal("caches", { keys, open });
      const { target, reload, fire } = preloadTarget({ pageClass });
      installPreloadReload(target);

      fire();
      await settle();

      expect(fetchMock).toHaveBeenCalledWith("/api/host/config", {
        cache: "no-store",
        credentials: "same-origin",
      });
      expect(open).not.toHaveBeenCalled();
      expect(reload).toHaveBeenCalledTimes(1);
    },
  );

  it("keeps the page when the latch cannot be recorded", async () => {
    const fetchMock = vi.fn(async () => shell());
    vi.stubGlobal("fetch", fetchMock);
    const denied = {
      getItem: () => {
        throw new Error("storage denied");
      },
      setItem: () => {
        throw new Error("storage denied");
      },
    } as unknown as Pick<Storage, "getItem" | "setItem">;
    const { target, reload, fire } = preloadTarget({ storage: denied });
    installPreloadReload(target);

    fire();
    await settle();
    expect(fetchMock).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();
  });
});

describe("the recovery route's return path", () => {
  it("puts the reader back on the route the recovery left", () => {
    history.replaceState({}, "", "/api/shell?to=%2Fchats%3Fx%3D1");
    restoreShellRoute();
    expect(`${location.pathname}${location.search}`).toBe("/chats?x=1");
  });

  it("refuses a path that names another origin", () => {
    history.replaceState({}, "", "/api/shell?to=%2F%2Fevil.test%2F");
    restoreShellRoute();
    expect(location.pathname).toBe("/");
  });
});

describe("automatic protocol-mismatch shell reload", () => {
  function shellWithBuild(build: string): Response {
    return new Response(
      `<!doctype html><html><head><meta name="neha-build" content="${build}"><script type="module" src="/assets/index-new.js"></script></head><body><div id="root"></div></body></html>`,
      { headers: { "content-type": "text/html; charset=utf-8" } },
    );
  }

  function setPageBuild(build: string | null) {
    document.querySelector('meta[name="neha-build"]')?.remove();
    if (build !== null) {
      const meta = document.createElement("meta");
      meta.name = "neha-build";
      meta.content = build;
      document.head.append(meta);
    }
  }

  it("reloads once when /api/shell serves the newer build matching the Space", async () => {
    setPageBuild("0.1.0+old");
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shellWithBuild("0.1.0+new")),
    );
    const deleted = vi.fn(async () => true);
    vi.stubGlobal("caches", {
      keys: vi.fn(async () => ["neha-shell-v12"]),
      open: vi.fn(async () => ({ delete: deleted })),
    });
    const navigate = vi.fn();

    try {
      await expect(tryAutoReloadOutdatedShell("0.1.0+new", navigate)).resolves.toBe(true);
      expect(deleted).toHaveBeenCalledWith("/");
      expect(navigate).toHaveBeenCalledWith("/api/shell?to=%2F");

      // A second refusal for the same {from, to} pair never reloads in a loop.
      await expect(tryAutoReloadOutdatedShell("0.1.0+new", navigate)).resolves.toBe(false);
      expect(navigate).toHaveBeenCalledTimes(1);

      // A genuinely newer target build is allowed one fresh attempt.
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => shellWithBuild("0.1.0+newer")),
      );
      await expect(tryAutoReloadOutdatedShell("0.1.0+newer", navigate)).resolves.toBe(true);
      expect(navigate).toHaveBeenCalledTimes(2);
    } finally {
      setPageBuild(null);
    }
  });

  it("blocks rolling-deploy A <-> B oscillation and honors beforeNavigate abort", async () => {
    const navigate = vi.fn();
    try {
      // Tab A reloads onto B.
      setPageBuild("0.1.0+A");
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => shellWithBuild("0.1.0+B")),
      );
      await expect(tryAutoReloadCompatibleShell("0.1.0+B", navigate)).resolves.toBe(true);
      expect(navigate).toHaveBeenCalledTimes(1);

      // Tab now on B hits a stale Pod serving A: reverse direction is blocked.
      setPageBuild("0.1.0+B");
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => shellWithBuild("0.1.0+A")),
      );
      await expect(tryAutoReloadCompatibleShell("0.1.0+A", navigate)).resolves.toBe(false);
      expect(navigate).toHaveBeenCalledTimes(1);

      // If beforeNavigate returns false after fetch, no navigation occurs and the pair is not burned.
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => shellWithBuild("0.1.0+C")),
      );
      await expect(
        tryAutoReloadCompatibleShell("0.1.0+C", navigate, window, () => false),
      ).resolves.toBe(false);
      expect(navigate).toHaveBeenCalledTimes(1);
      await expect(
        tryAutoReloadCompatibleShell("0.1.0+C", navigate, window, () => true),
      ).resolves.toBe(true);
      expect(navigate).toHaveBeenCalledTimes(2);
    } finally {
      setPageBuild(null);
    }
  });

  it("does not reload in a loop when /api/shell matches the current build or disagrees with WS", async () => {
    setPageBuild("0.1.0+new");
    const navigate = vi.fn();
    try {
      // Rolling mix: client & HTTP already on new, WS Pod briefly still on old.
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => shellWithBuild("0.1.0+new")),
      );
      await expect(tryAutoReloadOutdatedShell("0.1.0+old", navigate)).resolves.toBe(false);

      // Rolling mix: client on old, HTTP Pod still on mid while WS Pod expects new.
      setPageBuild("0.1.0+old");
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => shellWithBuild("0.1.0+mid")),
      );
      await expect(tryAutoReloadOutdatedShell("0.1.0+new", navigate)).resolves.toBe(false);
      expect(navigate).not.toHaveBeenCalled();
    } finally {
      setPageBuild(null);
    }
  });
});

describe("resetting local cache and reloading", () => {
  afterEach(() => {
    localStorage.clear();
  });

  it("clears neha-shell-* caches and record cursor while preserving unrelated preferences", async () => {
    localStorage.setItem(CURSOR_KEY, "14144");
    localStorage.setItem("neha.theme", "dark");
    const deletedBuckets: string[] = [];
    vi.stubGlobal("caches", {
      keys: vi.fn(async () => ["neha-shell-v11", "neha-shell-v12", "other-cache"]),
      delete: vi.fn(async (name: string) => {
        deletedBuckets.push(name);
        return true;
      }),
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shell()),
    );
    const navigate = vi.fn();

    await expect(resetAndReloadApp(navigate)).resolves.toBe(true);

    expect(deletedBuckets).toEqual(["neha-shell-v11", "neha-shell-v12"]);
    expect(localStorage.getItem(CURSOR_KEY)).toBeNull();
    expect(localStorage.getItem("neha.theme")).toBe("dark");
    expect(navigate).toHaveBeenCalledWith(`/api/shell?to=${encodeURIComponent("/")}`);
  });

  it("keeps shell caches and cursor intact when /api/shell is unreachable", async () => {
    localStorage.setItem(CURSOR_KEY, "14144");
    const deleteBucket = vi.fn(async () => true);
    vi.stubGlobal("caches", {
      keys: vi.fn(async () => ["neha-shell-v12"]),
      delete: deleteBucket,
    });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("offline", { status: 503 })),
    );
    const navigate = vi.fn();

    await expect(resetAndReloadApp(navigate)).resolves.toBe(false);

    expect(deleteBucket).not.toHaveBeenCalled();
    expect(localStorage.getItem(CURSOR_KEY)).toBe("14144");
    expect(navigate).not.toHaveBeenCalled();
  });
});
