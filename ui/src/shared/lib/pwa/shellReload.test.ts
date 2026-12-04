import { afterEach, describe, expect, it, vi } from "vitest";
import { reloadToCurrentShell, restoreShellRoute } from "./shellReload";

// The entry point the recovery route serves, as far as the page checks it.
function shell(): Response {
  return new Response(
    '<!doctype html><html><head><script type="module" src="/assets/index-abc.js"></script></head><body><div id="root"></div></body></html>',
    { headers: { "content-type": "text/html; charset=utf-8" } },
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
  sessionStorage.clear();
  history.replaceState({}, "", "/");
});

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
