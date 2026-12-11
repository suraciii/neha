import { afterEach, describe, expect, it, vi } from "vitest";
import { installPreloadReload, reloadToCurrentShell, restoreShellRoute } from "./shellReload";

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
  history.replaceState({}, "", "/");
});

// The cache purge and the recovery it gates are async; let their promises
// settle without waiting on real timers.
async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

// A window that records the preload handler, its reloads, and the latch it
// writes, so the guard can be exercised without navigating jsdom.
function preloadTarget(storage: Pick<Storage, "getItem" | "setItem"> = sessionStorage) {
  let handler: ((event: Event) => void) | null = null;
  const reload = vi.fn();
  const target = {
    addEventListener: (type: string, listener: EventListener) => {
      if (type === "vite:preloadError") handler = listener as (event: Event) => void;
    },
    location: { reload },
    sessionStorage: storage,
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

  it("drops the worker's cached shell before navigating", async () => {
    const order: string[] = [];
    const remove = vi.fn(async () => {
      order.push("delete");
      return true;
    });
    const open = vi.fn(async () => ({ delete: remove }));
    vi.stubGlobal("caches", { open });
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => shell()),
    );
    const navigate = vi.fn(() => {
      order.push("navigate");
    });

    await expect(reloadToCurrentShell(navigate)).resolves.toBe(true);

    expect(open).toHaveBeenCalledWith("neha-shell-v8");
    expect(remove).toHaveBeenCalledWith("/");
    expect(navigate).toHaveBeenCalledWith(`/api/shell?to=${encodeURIComponent("/")}`);
    expect(order).toEqual(["delete", "navigate"]);
  });

  it("still navigates when the shell cache cannot be read", async () => {
    vi.stubGlobal("caches", {
      open: vi.fn(async () => {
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
  it("reloads once and refuses a second reload inside the latch window", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
    const { target, reload, fire } = preloadTarget();
    installPreloadReload(target);

    const first = fire();
    await settle();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(first.preventDefault).toHaveBeenCalled();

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
    const open = vi.fn(async () => ({ delete: remove }));
    vi.stubGlobal("caches", { open });
    const { target, reload, fire } = preloadTarget();
    reload.mockImplementation(() => {
      order.push("reload");
    });
    installPreloadReload(target);

    fire();
    await settle();
    expect(open).toHaveBeenCalledWith("neha-shell-v8");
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
      open: vi.fn(async () => {
        throw new Error("cache denied");
      }),
    });
    const { target, reload, fire } = preloadTarget();
    installPreloadReload(target);

    fire();
    await settle();
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("keeps the page when the latch cannot be recorded", () => {
    const denied = {
      getItem: () => {
        throw new Error("storage denied");
      },
      setItem: () => {
        throw new Error("storage denied");
      },
    } as unknown as Pick<Storage, "getItem" | "setItem">;
    const { target, reload, fire } = preloadTarget(denied);
    installPreloadReload(target);

    fire();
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
