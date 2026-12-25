// The worker's Control-Plane entries share the Space's origin but are the
// server's routes, not its shell. A navigation to one must never be answered
// from or written into the `/` shell cache; a real Space page keeps the
// cached-shell behavior.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { runInNewContext } from "node:vm";

import { describe, expect, it, vi } from "vitest";

const ORIGIN = "https://space.example.com";
const SHELL = "neha-shell-v13";
const CACHED_SHELL = "<!doctype html><p>last good shell</p>";
// Pages the server owns: the Console router, the static launcher entries, and
// the auth handoff. The Console route ignores every trailing slash, and its
// sub-pages (`/console/*`) plus the admin sub-pages (`/admin/*`) are the
// server's too: a cached Space shell must never answer one.
const SERVER_PAGES = [
  "/account",
  "/host.html",
  "/host.html/",
  "/console",
  "/console/",
  "/console.html",
  "/console.html/",
  "/console/account",
  "/console/spaces",
  "/console/spaces/",
  "/console/admin/system",
  "/console/admin/system?tab=models",
  "/admin",
  "/admin/",
  "/admin//",
  "/admin?test=1",
  "/admin/accounts",
  "/admin/accounts/",
  "/connect",
  "/connect/",
  "/connect?pair=abc",
  "/device",
  "/invite",
  "/login",
  "/register",
  "/setup",
  "/space-invite",
  "/spaces.html",
  "/desktop.html",
  "/reset",
  "/your-spaces",
  "/__auth?code=one-time",
];

interface FetchEventLike {
  request?: {
    method: string;
    url: string;
    mode: string;
    headers: Headers;
  };
  respondWith?: (promise: Promise<Response>) => void;
  waitUntil?: (promise: Promise<unknown>) => void;
}

function fakeWorker(fetchImpl: (input: unknown, init?: RequestInit) => Promise<Response>) {
  const handlers = new Map<string, (event: FetchEventLike) => void>();
  const stores = new Map<string, Map<string, Response>>();
  const keyOf = (key: unknown) =>
    new URL(typeof key === "string" ? key : (key as { url: string }).url, ORIGIN).href;
  const cacheFor = (name: string) => {
    let store = stores.get(name);
    if (!store) {
      store = new Map();
      stores.set(name, store);
    }
    const entries = store;
    return {
      put: async (key: unknown, response: Response) => {
        entries.set(keyOf(key), response.clone());
      },
      add: async (key: string) => {
        const response = await fetchImpl(key);
        if (!response.ok) throw new Error(`cannot add ${key}`);
        entries.set(keyOf(key), response.clone());
      },
      keys: async () => [...entries.keys()].map((url) => ({ url })),
      match: async (key: unknown) => entries.get(keyOf(key))?.clone(),
    };
  };
  const cacheApi = {
    open: async (name: string) => cacheFor(name),
    match: async (key: unknown) => {
      for (const name of stores.keys()) {
        const hit = await cacheFor(name).match(key);
        if (hit) return hit;
      }
      return undefined;
    },
    keys: async () => [...stores.keys()],
    delete: async (name: string) => stores.delete(name),
  };
  const fetchMock = vi.fn(fetchImpl);
  const self = {
    addEventListener: (type: string, handler: (event: FetchEventLike) => void) =>
      handlers.set(type, handler),
    skipWaiting: async () => undefined,
    registration: { showNotification: vi.fn(async () => undefined) },
    clients: {
      claim: async () => undefined,
      matchAll: vi.fn(async () => []),
      openWindow: vi.fn(async () => null),
    },
    location: { origin: ORIGIN },
  };
  runInNewContext(readFileSync(resolve(process.cwd(), "public", "sw.js"), "utf8"), {
    self,
    caches: cacheApi,
    fetch: fetchMock,
    Response,
    URL,
    location: { origin: ORIGIN },
    navigator: { language: "en-US" },
    console,
    setTimeout,
    clearTimeout,
  });
  return { handlers, cacheFor, fetchMock };
}

// Dispatches one navigation the way the worker's fetch listener does and
// reports whether the worker claimed it.
async function dispatch(
  worker: ReturnType<typeof fakeWorker>,
  path: string,
): Promise<{ responded: boolean; response?: Response }> {
  let answered: Promise<Response> | undefined;
  const background: Promise<unknown>[] = [];
  worker.handlers.get("fetch")?.({
    request: {
      method: "GET",
      url: `${ORIGIN}${path}`,
      mode: "navigate",
      headers: new Headers(),
    },
    respondWith: (promise) => {
      answered = promise;
    },
    waitUntil: (promise) => {
      background.push(promise);
    },
  });
  if (!answered) return { responded: false };
  const response = await answered;
  await Promise.allSettled(background);
  return { responded: true, response };
}

// A navigation the worker is expected to claim.
async function navigate(worker: ReturnType<typeof fakeWorker>, path: string): Promise<Response> {
  const { responded, response } = await dispatch(worker, path);
  if (!responded || !response) throw new Error(`the worker did not answer ${path}`);
  return response;
}

function page(body: string): Response {
  return new Response(body, { status: 200, headers: { "content-type": "text/html" } });
}

async function seed(worker: ReturnType<typeof fakeWorker>): Promise<void> {
  await worker
    .cacheFor(SHELL)
    .put(
      "/",
      new Response(CACHED_SHELL, { status: 200, headers: { "content-type": "text/html" } }),
    );
}

describe("the installed shell worker's Control-Plane entries", () => {
  it("leaves each server-owned navigation to the server", async () => {
    for (const path of SERVER_PAGES) {
      const worker = fakeWorker(async () => page("<p>server page</p>"));
      await seed(worker);

      const { responded } = await dispatch(worker, path);

      // The server answers: the worker never consults or fills the shell cache.
      expect(responded, path).toBe(false);
      expect(worker.fetchMock, path).not.toHaveBeenCalled();
      const cached = await worker.cacheFor(SHELL).match("/");
      if (!cached) throw new Error("the shell cache lost its entry");
      expect(await cached.text()).toBe(CACHED_SHELL);
    }
  });

  // The Control-Plane entries share the origin and also have #root and an
  // entry script; only the Space build marker lets a response replace the
  // cached shell. The fixture carries the page as today's Console and as an
  // older deployment's Host.
  it.each([
    [
      "Console",
      "console-page",
      '<!doctype html><html class="console-page"><div id="root"></div><script src="/assets/console.js"></script></html>',
    ],
    [
      "Host",
      "host-page",
      '<!doctype html><html class="host-page"><div id="root"></div><script src="/assets/host.js"></script></html>',
    ],
  ])("never publishes a %s page as the Space shell", async (_name, marker, controlPlanePage) => {
    const assets = new Response("console.log(1)", {
      status: 200,
      headers: { "content-type": "text/javascript" },
    });
    for (const seeded of [true, false]) {
      const worker = fakeWorker(async (input) =>
        String(input).startsWith("/assets/") ? assets.clone() : page(controlPlanePage),
      );
      if (seeded) await seed(worker);

      const response = await navigate(worker, seeded ? "/chats" : "/");
      const cached = await worker.cacheFor(SHELL).match("/");
      if (seeded) {
        // The cached Space shell answers, and the Control-Plane body must not replace it.
        expect(await response.text()).toBe(CACHED_SHELL);
        if (!cached) throw new Error("the shell cache lost its entry");
        expect(await cached.text()).toBe(CACHED_SHELL);
      } else {
        // With no shell yet, the server's page is the answer, but it is never
        // published as the Space shell.
        expect(await response.text()).toContain(marker);
        expect(cached).toBeUndefined();
      }
    }
  });

  it.each(["/console/account", "/console/spaces", "/admin/accounts"])(
    "sends a %s navigation to the network instead of answering from the Space shell",
    async (path) => {
      const worker = fakeWorker(async () => {
        throw new TypeError("offline");
      });
      await seed(worker);

      const { responded } = await dispatch(worker, path);

      // The server owns the route even when it cannot be reached: the worker
      // neither claims the navigation from the cached shell nor fills the cache.
      expect(responded).toBe(false);
      expect(worker.fetchMock).not.toHaveBeenCalled();
      const cached = await worker.cacheFor(SHELL).match("/");
      if (!cached) throw new Error("the shell cache lost its entry");
      expect(await cached.text()).toBe(CACHED_SHELL);
    },
  );

  // Only `/console/…` and `/admin/…` are server routes: a name that merely
  // starts with those words stays a Space page.
  it.each(["/chats", "/administrator", "/consoles"])(
    "keeps answering a %s Space page from the cached shell",
    async (path) => {
      const worker = fakeWorker(async () => page("<p>network shell</p>"));
      await seed(worker);

      const response = await navigate(worker, path);
      expect(await response.text()).toBe(CACHED_SHELL);
    },
  );

  it("keeps the cached shell for a Space page when the network is gone", async () => {
    const worker = fakeWorker(async () => {
      throw new TypeError("offline");
    });
    await seed(worker);

    const response = await navigate(worker, "/");
    expect(await response.text()).toBe(CACHED_SHELL);
  });
});
