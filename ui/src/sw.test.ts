import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { runInNewContext } from "node:vm";

import { describe, expect, it, vi } from "vitest";

const SHELL = "neha-shell-v13";
const SHELL_HTML =
  '<!doctype html><meta name="neha-client" content="space"><div id="root"></div><script src="/assets/app.js"></script>';
const LAST_GOOD = "<!doctype html><p>last good shell</p>";
// The Control-Plane root as served now and as an older deployment serves it.
// Both markers and both entry script names must retire the Space worker.
const CONTROL_PLANE_ROOTS = [
  [
    "Console",
    '<!doctype html><html class="console-page"><div id="root"></div><script type="module" src="/assets/console-abc.js"></script></html>',
  ],
  [
    "Host",
    '<!doctype html><html class="host-page"><div id="root"></div><script type="module" src="/assets/host-123.js"></script></html>',
  ],
] as const;

type Handler = (event: {
  request?: {
    method: string;
    url: string;
    mode: string;
    headers: Headers;
  };
  data?: { json: () => unknown };
  notification?: { close: () => void; data?: { url?: string } };
  respondWith?: (promise: Promise<Response>) => void;
  waitUntil?: (promise: Promise<unknown>) => void;
}) => void;

function fakeWorker(
  fetchImpl: (input: unknown, init?: RequestInit) => Promise<Response>,
  language = "en-US",
) {
  const handlers = new Map<string, Handler>();
  const stores = new Map<string, Map<string, Response>>();
  const cachePuts: string[] = [];
  const keyOf = (key: unknown) =>
    new URL(
      typeof key === "string" ? key : (key as { url: string }).url,
      "https://space.example.com",
    ).href;
  const cacheFor = (name: string) => {
    let store = stores.get(name);
    if (!store) {
      store = new Map();
      stores.set(name, store);
    }
    return {
      put: async (key: unknown, response: Response) => {
        const normalized = keyOf(key);
        cachePuts.push(normalized);
        store!.set(normalized, response.clone());
      },
      add: async (key: string) => {
        const response = await fetchImpl(key);
        if (!response.ok) throw new Error(`cannot add ${key}`);
        store!.set(keyOf(key), response.clone());
      },
      keys: async () => [...store!.keys()].map((url) => ({ url })),
      match: async (key: unknown) => store!.get(keyOf(key))?.clone(),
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
  const showNotification = vi.fn(async () => undefined);
  const unregister = vi.fn(async () => true);
  const focus = vi.fn(async () => undefined);
  const navigate = vi.fn(async () => null);
  const openWindow = vi.fn(async () => null);
  const clients = {
    claim: async () => undefined,
    matchAll: vi.fn(async () => [] as { focus: typeof focus; navigate: typeof navigate }[]),
    openWindow,
  };
  const self = {
    addEventListener: (type: string, handler: Handler) => handlers.set(type, handler),
    skipWaiting: async () => undefined,
    registration: { showNotification, unregister },
    clients,
    location: { origin: "https://space.example.com" },
  };

  runInNewContext(readFileSync(resolve(process.cwd(), "public", "sw.js"), "utf8"), {
    self,
    caches: cacheApi,
    fetch: fetchMock,
    Response,
    URL,
    location: { origin: "https://space.example.com" },
    navigator: { language },
    console,
    setTimeout,
    clearTimeout,
  });

  return {
    handlers,
    cacheFor,
    cacheApi,
    cachePuts,
    fetchMock,
    clients,
    showNotification,
    unregister,
    focus,
    navigate,
    openWindow,
  };
}

async function pushed(handlers: Map<string, Handler>, payload: unknown): Promise<void> {
  let answered: Promise<unknown> | undefined;
  handlers.get("push")?.({
    data: { json: () => payload },
    waitUntil: (promise) => {
      answered = promise;
    },
  });
  if (!answered) throw new Error("the worker did not answer the push");
  await answered;
}

async function clicked(
  handlers: Map<string, Handler>,
  url: string,
): Promise<{ close: ReturnType<typeof vi.fn> }> {
  const close = vi.fn();
  let answered: Promise<unknown> | undefined;
  handlers.get("notificationclick")?.({
    notification: { close, data: { url } },
    waitUntil: (promise) => {
      answered = promise;
    },
  });
  if (!answered) throw new Error("the worker did not answer the click");
  await answered;
  return { close };
}

async function seed(worker: ReturnType<typeof fakeWorker>) {
  await worker
    .cacheFor(SHELL)
    .put("/", new Response(LAST_GOOD, { status: 200, headers: { "content-type": "text/html" } }));
}

async function goodFetch(input: unknown): Promise<Response> {
  if (String(input).startsWith("/assets/")) {
    return new Response("console.log(1)", {
      status: 200,
      headers: { "content-type": "text/javascript" },
    });
  }
  return new Response(SHELL_HTML, {
    status: 200,
    headers: { "content-type": "text/html" },
  });
}

function navigate(handlers: Map<string, Handler>, path = "/"): Promise<Response> {
  let answered: Promise<Response> | undefined;
  handlers.get("fetch")?.({
    request: {
      method: "GET",
      url: `https://space.example.com${path}`,
      mode: "navigate",
      headers: new Headers(),
    },
    respondWith: (promise) => {
      answered = promise;
    },
    waitUntil: (promise) => {
      void promise.catch(() => undefined);
    },
  });
  if (!answered) throw new Error("the worker did not answer the navigation");
  return answered;
}

function resource(handlers: Map<string, Handler>, path: string, mode = "cors"): Promise<Response> {
  let answered: Promise<Response> | undefined;
  handlers.get("fetch")?.({
    request: {
      method: "GET",
      url: `https://space.example.com${path}`,
      mode,
      headers: new Headers(),
    },
    respondWith: (promise) => {
      answered = promise;
    },
  });
  if (!answered) throw new Error("the worker did not answer the request");
  return answered;
}

describe("the installed shell worker", () => {
  it("keeps the last good shell when the proxy returns an error", async () => {
    const worker = fakeWorker(
      async () =>
        new Response("bad gateway", {
          status: 502,
          headers: { "content-type": "text/html" },
        }),
    );
    await seed(worker);

    const response = await navigate(worker.handlers, "/chats");
    expect(await response.text()).toBe(LAST_GOOD);
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toBe(LAST_GOOD);
  });

  it("publishes a verified shell", async () => {
    const worker = fakeWorker(goodFetch);

    const response = await navigate(worker.handlers);
    expect(await response.text()).toContain('id="root"');
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toContain('id="root"');
  });

  it("does not publish a successful page that is not the app", async () => {
    const worker = fakeWorker(
      async () =>
        new Response("<html><p>maintenance</p></html>", {
          status: 200,
          headers: { "content-type": "text/html" },
        }),
    );
    await seed(worker);

    const response = await navigate(worker.handlers);
    expect(await response.text()).toBe(LAST_GOOD);
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toBe(LAST_GOOD);
  });

  it("falls back to the shell when the network is down", async () => {
    const worker = fakeWorker(async () => {
      throw new TypeError("offline");
    });
    await seed(worker);

    const response = await navigate(worker.handlers);
    expect(await response.text()).toBe(LAST_GOOD);
  });

  it("serves the fresh shell on navigation when the network answers promptly", async () => {
    const worker = fakeWorker(goodFetch);
    await seed(worker);

    const response = await navigate(worker.handlers, "/chats");
    expect(await response.text()).toContain('id="root"');
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toContain('id="root"');
    expect(worker.fetchMock).toHaveBeenCalled();
  });

  it("answers a cached shell when a slow network exceeds the navigation timeout", async () => {
    vi.useFakeTimers();
    try {
      const worker = fakeWorker(() => new Promise<Response>(() => undefined));
      await seed(worker);

      const pending = navigate(worker.handlers, "/chats");
      await vi.advanceTimersByTimeAsync(2500);
      const response = await pending;
      expect(await response.text()).toBe(LAST_GOOD);
      expect(worker.fetchMock).toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("reads the network first when sign-in lands on the shell", async () => {
    const worker = fakeWorker(goodFetch);
    await seed(worker);

    const response = await navigate(worker.handlers, "/?auth=ok");

    // The cached shell predates the session; the sign-in landing republishes
    // the fresh one before answering.
    expect(await response.text()).toContain('id="root"');
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toContain('id="root"');
    expect(worker.fetchMock).toHaveBeenCalled();
  });

  it("keeps the last shell when the sign-in landing cannot be reached", async () => {
    const worker = fakeWorker(async () => {
      throw new TypeError("offline");
    });
    await seed(worker);

    const response = await navigate(worker.handlers, "/?auth=ok");

    expect(await response.text()).toBe(LAST_GOOD);
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toBe(LAST_GOOD);
  });

  it("does not republish a failed sign-in landing", async () => {
    const worker = fakeWorker(
      async () =>
        new Response("login", {
          status: 302,
          headers: { location: "/login", "content-type": "text/html" },
        }),
    );
    await seed(worker);

    const response = await navigate(worker.handlers, "/?auth=ok");

    expect(await response.text()).toBe(LAST_GOOD);
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toBe(LAST_GOOD);
  });

  it("answers unreachable when a failed sign-in has no cached shell", async () => {
    const worker = fakeWorker(async () => {
      throw new TypeError("offline");
    });

    const response = await navigate(worker.handlers, "/?auth=ok");

    expect(response.status).toBe(503);
    expect(await response.text()).toContain("This Space cannot be reached.");
  });

  it("leaves the API to the Space", () => {
    const worker = fakeWorker(async () => new Response("not used"));
    let answered = false;
    worker.handlers.get("fetch")?.({
      request: {
        method: "GET",
        url: "https://space.example.com/api/me",
        mode: "cors",
        headers: new Headers(),
      },
      respondWith: () => {
        answered = true;
      },
    });
    expect(answered).toBe(false);
  });

  it("revalidates a stable shell resource", async () => {
    const worker = fakeWorker(async () => new Response("new manifest"));
    await worker.cacheFor(SHELL).put("/manifest.webmanifest", new Response("old manifest"));

    const response = await resource(worker.handlers, "/manifest.webmanifest");
    expect(await response.text()).toBe("new manifest");
    expect(await (await worker.cacheFor(SHELL).match("/manifest.webmanifest"))!.text()).toBe(
      "new manifest",
    );
    expect(worker.fetchMock.mock.calls.at(-1)?.[1]).toEqual({ cache: "no-cache" });
  });

  it.each(["/assets/app.js", "/manifest.webmanifest"])(
    "keeps the downloaded %s when the cache is full",
    async (path) => {
      const worker = fakeWorker(async () => new Response("fresh"));
      const cache = worker.cacheFor(SHELL);
      vi.spyOn(worker.cacheApi, "open").mockResolvedValue(cache);
      vi.spyOn(cache, "put").mockRejectedValue(new DOMException("full", "QuotaExceededError"));

      const response = await resource(worker.handlers, path);
      expect(cache.put).toHaveBeenCalledOnce();
      expect(response.status).toBe(200);
      expect(await response.text()).toBe("fresh");
    },
  );

  it("serves a content-named asset from the cache first", async () => {
    const worker = fakeWorker(async () => new Response("new asset"));
    await worker.cacheFor(SHELL).put("/assets/app.js", new Response("old asset"));

    const response = await resource(worker.handlers, "/assets/app.js");
    expect(await response.text()).toBe("old asset");
    expect(worker.fetchMock).not.toHaveBeenCalled();
  });

  it("serves cached fonts and icons without hitting the network", async () => {
    const worker = fakeWorker(async () => new Response("fresh"));
    await worker.cacheFor(SHELL).put("/fonts/Inter-latin.woff2", new Response("cached font"));
    await worker.cacheFor(SHELL).put("/icons/neha-mark.png", new Response("cached icon"));

    expect(await (await resource(worker.handlers, "/fonts/Inter-latin.woff2")).text()).toBe(
      "cached font",
    );
    expect(await (await resource(worker.handlers, "/icons/neha-mark.png")).text()).toBe(
      "cached icon",
    );
    expect(worker.fetchMock).not.toHaveBeenCalled();
  });

  it("caches chat-die motion atlases on demand and serves cached atlases offline", async () => {
    const worker = fakeWorker(async () => new Response("atlas-v1"));

    // First fetch populates runtime cache without requiring install precache.
    const first = await resource(worker.handlers, "/icons/chat-die/empty.webp");
    expect(await first.text()).toBe("atlas-v1");
    expect(await (await worker.cacheFor(SHELL).match("/icons/chat-die/empty.webp"))!.text()).toBe(
      "atlas-v1",
    );

    // Subsequent fetches serve directly from cache without hitting the network.
    worker.fetchMock.mockClear();
    const second = await resource(worker.handlers, "/icons/chat-die/empty.webp");
    expect(await second.text()).toBe("atlas-v1");
    expect(worker.fetchMock).not.toHaveBeenCalled();

    // Offline serves the cached atlas without failing.
    const offline = fakeWorker(async () => {
      throw new Error("offline");
    });
    await offline.cacheFor(SHELL).put("/icons/chat-die/empty.webp", new Response("atlas-v1"));
    const cached = await resource(offline.handlers, "/icons/chat-die/empty.webp");
    expect(await cached.text()).toBe("atlas-v1");
  });

  it("skips refetching already-cached assets and redundant shell writes when refreshing the shell", async () => {
    const baseShell = (title: string) =>
      `<!doctype html><title>${title}</title><meta name="neha-client" content="space"><link rel="stylesheet" href="/assets/app-123.css"><link rel="preload" as="image" href="/assets/sprite-123.svg"><div id="root"></div><script src="/assets/app-123.js"></script>`;
    const initial = baseShell("Neha");
    const renamed = baseShell("Work");
    expect(renamed).not.toBe(initial);

    let currentHtml = renamed;
    const worker = fakeWorker(async (input) => {
      const url = typeof input === "string" ? input : (input as { url?: string }).url;
      if (url === "/" || (url && new URL(url).pathname === "/")) {
        return new Response(currentHtml, {
          status: 200,
          headers: { "content-type": "text/html" },
        });
      }
      throw new Error(`unexpected asset fetch: ${String(url)}`);
    });
    const cache = worker.cacheFor(SHELL);
    await cache.put("/", new Response(initial, { headers: { "content-type": "text/html" } }));
    await cache.put(
      "/assets/app-123.js",
      new Response("console.log(1)", { headers: { "content-type": "text/javascript" } }),
    );
    await cache.put(
      "/assets/app-123.css",
      new Response("body{}", { headers: { "content-type": "text/css" } }),
    );
    await cache.put(
      "/assets/sprite-123.svg",
      new Response("<svg></svg>", { headers: { "content-type": "image/svg+xml" } }),
    );

    worker.cachePuts.length = 0;

    // 1) A renamed Space updates `/` without refetching already-cached `/assets/*`.
    const renamedResponse = await navigate(worker.handlers, "/");
    expect(await renamedResponse.text()).toBe(renamed);
    expect(await (await cache.match("/"))?.text()).toBe(renamed);
    expect(worker.fetchMock).toHaveBeenCalledTimes(1);
    expect(worker.cachePuts).toEqual(["https://space.example.com/"]);

    // 2) Re-navigating with identical HTML skips rewriting `/` in CacheStorage.
    worker.cachePuts.length = 0;
    currentHtml = renamed;
    const repeatResponse = await navigate(worker.handlers, "/");
    expect(await repeatResponse.text()).toBe(renamed);
    expect(worker.fetchMock).toHaveBeenCalledTimes(2);
    expect(worker.cachePuts).toEqual([]);
  });
  it("does not install an error page as the shell", async () => {
    const worker = fakeWorker(async (input) => {
      if (input === "/") {
        return new Response("bad gateway", {
          status: 502,
          headers: { "content-type": "text/html" },
        });
      }
      return new Response("ok");
    });

    let installed: Promise<unknown> | undefined;
    worker.handlers.get("install")?.({
      waitUntil: (promise) => {
        installed = promise;
      },
    });
    await expect(installed!).rejects.toThrow();

    expect(await worker.cacheFor(SHELL).match("/")).toBeUndefined();
  });

  it("does not install a shell whose asset is an error page", async () => {
    const worker = fakeWorker(async (input) => {
      if (input === "/") {
        return new Response(SHELL_HTML, {
          status: 200,
          headers: { "content-type": "text/html" },
        });
      }
      if (String(input).startsWith("/assets/")) {
        return new Response("maintenance", {
          status: 200,
          headers: { "content-type": "text/html" },
        });
      }
      return new Response("ok");
    });

    let installed: Promise<unknown> | undefined;
    worker.handlers.get("install")?.({
      waitUntil: (promise) => {
        installed = promise;
      },
    });
    await expect(installed!).rejects.toThrow();

    expect(await worker.cacheFor(SHELL).match("/")).toBeUndefined();
  });

  it("keeps a working older shell through a failed update and an offline open", async () => {
    const oldCache = "neha-shell-v3";
    const worker = fakeWorker(async (input) => {
      if (input === "/") {
        return new Response(SHELL_HTML, {
          status: 200,
          headers: { "content-type": "text/html" },
        });
      }
      if (String(input).startsWith("/assets/")) {
        return new Response("missing", { status: 500 });
      }
      return new Response("ok");
    });
    await worker
      .cacheFor(oldCache)
      .put("/", new Response(LAST_GOOD, { status: 200, headers: { "content-type": "text/html" } }));

    let installed: Promise<unknown> | undefined;
    worker.handlers.get("install")?.({
      waitUntil: (promise) => {
        installed = promise;
      },
    });
    await expect(installed!).rejects.toThrow();

    // The failed update never activates, so the older cache is still there.
    expect(await worker.cacheFor(SHELL).match("/")).toBeUndefined();
    expect(await (await worker.cacheFor(oldCache).match("/"))!.text()).toBe(LAST_GOOD);

    // Even if activation runs, a worker with no published shell must not
    // delete the last working cache.
    let activated: Promise<unknown> | undefined;
    worker.handlers.get("activate")?.({
      waitUntil: (promise) => {
        activated = promise;
      },
    });
    await activated;
    expect(await (await worker.cacheFor(oldCache).match("/"))!.text()).toBe(LAST_GOOD);

    // An offline open still has a shell to show.
    worker.fetchMock.mockRejectedValue(new TypeError("offline"));
    const response = await navigate(worker.handlers);
    expect(await response.text()).toBe(LAST_GOOD);
  });

  it("serves the last complete shell when a candidate's asset fails", async () => {
    const worker = fakeWorker(async (input) => {
      if (String(input).startsWith("/assets/")) {
        return new Response("missing", { status: 500 });
      }
      return new Response(SHELL_HTML, {
        status: 200,
        headers: { "content-type": "text/html" },
      });
    });
    await seed(worker);

    const response = await navigate(worker.handlers);
    expect(await response.text()).toBe(LAST_GOOD);
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toBe(LAST_GOOD);
  });

  it("does not publish a page with no entry script", async () => {
    const worker = fakeWorker(
      async () =>
        new Response(
          '<!doctype html><meta name="neha-client" content="space"><div id="root"></div><link href="/assets/app.css" rel="stylesheet">',
          { status: 200, headers: { "content-type": "text/html" } },
        ),
    );
    await seed(worker);

    const response = await navigate(worker.handlers);
    expect(await response.text()).toBe(LAST_GOOD);
    expect(await (await worker.cacheFor(SHELL).match("/"))!.text()).toBe(LAST_GOOD);
  });

  it("shows a finished run in the device's language", async () => {
    const worker = fakeWorker(async () => new Response("ok"));
    await pushed(worker.handlers, {
      kind: "finished",
      title: "Scout",
      url: "/?chat=h1&message=m1",
      tag: "chat-h1",
    });

    expect(worker.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({
        badge: "/icons/badge-192.png",
        body: "Finished.",
        data: { url: "/?chat=h1&message=m1" },
        tag: "chat-h1",
      }),
    );
  });

  it("shows a stopped automation with a localized title", async () => {
    const worker = fakeWorker(async () => new Response("ok"));
    await pushed(worker.handlers, {
      kind: "automation_stopped",
      title: "Automation stopped",
      url: "/",
      tag: "automation-stopped:w1",
    });
    expect(worker.showNotification).toHaveBeenCalledWith(
      "Automation stopped",
      expect.objectContaining({
        body: "An Automation you created stopped.",
        data: { url: "/" },
        tag: "automation-stopped:w1",
      }),
    );
  });

  it("shows an approval in Chinese and closes the notification on click", async () => {
    const worker = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(worker.handlers, {
      kind: "approval",
      title: "Scout",
      url: "/?chat=h1&approval=a1",
      tag: "chat-h1",
    });
    expect(worker.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({ body: "需要你的审批。" }),
    );

    worker.clients.matchAll.mockResolvedValue([{ focus: worker.focus, navigate: worker.navigate }]);
    worker.navigate.mockImplementation(async () => ({ focus: worker.focus }) as never);
    const click = await clicked(worker.handlers, "/?chat=h1&approval=a1");
    expect(click.close).toHaveBeenCalled();
    expect(worker.focus).toHaveBeenCalled();
    expect(worker.navigate).toHaveBeenCalledWith("https://space.example.com/?chat=h1&approval=a1");
    expect(worker.openWindow).not.toHaveBeenCalled();
  });

  it("shows a credential request in the device's language", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "credential",
      title: "Scout",
      url: "/?chat=h1&credential=v1",
      tag: "chat-h1",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({
        body: "Needs a credential.",
        data: { url: "/?chat=h1&credential=v1" },
        tag: "chat-h1",
      }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "credential",
      title: "Scout",
      url: "/?chat=h1&credential=v1",
      tag: "chat-h1",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({ body: "需要你提供凭证。" }),
    );
  });

  it("shows a Question in English and Chinese", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "question",
      title: "Scout",
      url: "/?chat=h1&question=q1",
      tag: "chat-h1",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({ body: "Has a question for you." }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "question",
      title: "Scout",
      url: "/?chat=h1&question=q1",
      tag: "chat-h1",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({ body: "有问题想问你。" }),
    );
  });

  it("shows a control request in English and Chinese", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "control_request",
      title: "Scout",
      url: "/?chat=h1&control_request=t1",
      tag: "chat-h1",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({
        body: "Waiting for you to take control.",
        data: { url: "/?chat=h1&control_request=t1" },
        tag: "chat-h1",
      }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "control_request",
      title: "Scout",
      url: "/?chat=h1&control_request=t1",
      tag: "chat-h1",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "Scout",
      expect.objectContaining({ body: "请求你控制屏幕。" }),
    );
  });

  it.each([
    ["summon_decision", "Needs your decision.", "需要你的决定。"],
    ["summon_advice", "Wants your input.", "想听听你的意见。"],
    ["summon_material", "Needs information from you.", "需要你提供资料。"],
    ["summon_review", "Ready for your review.", "请你查看确认。"],
    ["summon", "Waiting for your reply.", "在等你回复。"],
    ["summon_blocked", "Waiting for your reply.", "在等你回复。"],
  ])("shows a %s summon in the device's language", async (kind, englishBody, chineseBody) => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind,
      title: "Neha",
      url: "/?requests=1",
      tag: "summon:c1",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({
        body: englishBody,
        data: { url: "/?requests=1" },
        tag: "summon:c1",
      }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind,
      title: "Neha",
      url: "/?requests=1",
      tag: "summon:c1",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({ body: chineseBody }),
    );
  });

  it("shows an aggregate summon with its folded count in the device's language", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "summon_aggregate",
      title: "Neha",
      url: "/?requests=1",
      tag: "summon:batch",
      count: 3,
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({
        body: "3 more items need you.",
        data: { url: "/?requests=1" },
        tag: "summon:batch",
      }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "summon_aggregate",
      title: "Neha",
      url: "/?requests=1",
      count: 3,
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({ body: "还有 3 项等你处理。" }),
    );

    const singularEnglish = fakeWorker(async () => new Response("ok"));
    await pushed(singularEnglish.handlers, {
      kind: "summon_aggregate",
      title: "Neha",
      url: "/?requests=1",
      tag: "summon:batch",
      count: 1,
    });
    expect(singularEnglish.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({
        body: "1 more item needs you.",
        data: { url: "/?requests=1" },
        tag: "summon:batch",
      }),
    );

    const singularChinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(singularChinese.handlers, {
      kind: "summon_aggregate",
      title: "Neha",
      url: "/?requests=1",
      count: 1,
    });
    expect(singularChinese.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({ body: "还有 1 项等你处理。" }),
    );

    const missingCount = fakeWorker(async () => new Response("ok"));
    await pushed(missingCount.handlers, { kind: "summon_aggregate", title: "Neha" });
    expect(missingCount.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({ body: "1 more item needs you." }),
    );

    const zeroCount = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(zeroCount.handlers, { kind: "summon_aggregate", title: "Neha", count: 0 });
    expect(zeroCount.showNotification).toHaveBeenCalledWith(
      "Neha",
      expect.objectContaining({ body: "还有 1 项等你处理。" }),
    );
  });

  it("shows an announcement mention with or without an actor in the device's language", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "announcement",
      title: "Design",
      actor: "Ava",
      url: "/?chat=g1&message=m1",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Design",
      expect.objectContaining({ body: "Ava mentioned everyone." }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "announcement",
      title: "产品组",
      actor: "陈澄",
      url: "/?chat=g1&message=m1",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "产品组",
      expect.objectContaining({ body: "陈澄 提到了所有人。" }),
    );

    const englishNoActor = fakeWorker(async () => new Response("ok"));
    await pushed(englishNoActor.handlers, {
      kind: "announcement",
      title: "Design",
      actor: "  ",
    });
    expect(englishNoActor.showNotification).toHaveBeenCalledWith(
      "Design",
      expect.objectContaining({ body: "Someone mentioned everyone." }),
    );

    const chineseNoActor = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chineseNoActor.handlers, { kind: "announcement", title: "产品组" });
    expect(chineseNoActor.showNotification).toHaveBeenCalledWith(
      "产品组",
      expect.objectContaining({ body: "有人提到了所有人。" }),
    );
  });

  it("names the sender of a Group mention in the device's language", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "message",
      title: "Design",
      actor: "Ava",
      url: "/?chat=g1&message=m1",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Design",
      expect.objectContaining({ body: "Ava mentioned you." }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "message",
      title: "Design",
      actor: "Ava",
      url: "/?chat=g1&message=m1",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "Design",
      expect.objectContaining({ body: "Ava 提到了你。" }),
    );
  });

  it("shows a computer_update push with the Computer name in English and Chinese", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "computer_update",
      title: "A Computer needs an update",
      actor: "Desk Mac",
      url: "/settings/computers",
      tag: "computer-update:c1:2027.1.1:abc",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Computer update",
      expect.objectContaining({
        body: "Desk Mac needs a Neha update.",
        data: { url: "/settings/computers" },
        tag: "computer-update:c1:2027.1.1:abc",
      }),
    );

    const englishNoActor = fakeWorker(async () => new Response("ok"));
    await pushed(englishNoActor.handlers, {
      kind: "computer_update",
      url: "/settings/computers",
    });
    expect(englishNoActor.showNotification).toHaveBeenCalledWith(
      "Computer update",
      expect.objectContaining({ body: "A Computer needs an update." }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "computer_update",
      actor: "Desk Mac",
      url: "/settings/computers",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "电脑更新",
      expect.objectContaining({ body: "Desk Mac 需要更新 Neha。" }),
    );

    const chineseNoActor = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chineseNoActor.handlers, {
      kind: "computer_update",
      url: "/settings/computers",
    });
    expect(chineseNoActor.showNotification).toHaveBeenCalledWith(
      "电脑更新",
      expect.objectContaining({ body: "有一台电脑需要更新。" }),
    );
  });

  it("uses a generic mention body when a mention payload has no actor", async () => {
    const english = fakeWorker(async () => new Response("ok"));
    await pushed(english.handlers, {
      kind: "message",
      title: "Design",
      url: "/?chat=g1&message=m1",
    });
    expect(english.showNotification).toHaveBeenCalledWith(
      "Design",
      expect.objectContaining({ body: "Someone mentioned you." }),
    );

    const chinese = fakeWorker(async () => new Response("ok"), "zh-CN");
    await pushed(chinese.handlers, {
      kind: "message",
      title: "产品组",
      url: "/?chat=g1&message=m1",
    });
    expect(chinese.showNotification).toHaveBeenCalledWith(
      "产品组",
      expect.objectContaining({ body: "有人提到了你。" }),
    );
  });

  it("opens a window when the click cannot focus the app", async () => {
    const worker = fakeWorker(async () => new Response("ok"));
    worker.clients.matchAll.mockResolvedValue([{ focus: worker.focus, navigate: worker.navigate }]);
    worker.focus.mockRejectedValue(new Error("the window is gone"));
    await clicked(worker.handlers, "/?chat=h3");

    expect(worker.openWindow).toHaveBeenCalledWith("https://space.example.com/?chat=h3");
  });

  it("opens a window when navigation returns no client", async () => {
    const worker = fakeWorker(async () => new Response("ok"));
    worker.clients.matchAll.mockResolvedValue([{ focus: worker.focus, navigate: worker.navigate }]);
    await clicked(worker.handlers, "/?chat=h4");

    expect(worker.navigate).toHaveBeenCalled();
    expect(worker.openWindow).toHaveBeenCalledWith("https://space.example.com/?chat=h4");
  });

  it("opens a window when the click has none", async () => {
    const worker = fakeWorker(async () => new Response("ok"));
    await clicked(worker.handlers, "/?chat=h2");

    expect(worker.openWindow).toHaveBeenCalledWith("https://space.example.com/?chat=h2");
  });

  it("drops an older shell cache on activation", async () => {
    const worker = fakeWorker(async () => new Response("ok"));
    await worker.cacheFor("neha-shell-v3").put("/", new Response("old"));
    await worker.cacheFor(SHELL).put("/", new Response("current"));

    let activated: Promise<unknown> | undefined;
    worker.handlers.get("activate")?.({
      waitUntil: (promise) => {
        activated = promise;
      },
    });
    await activated;

    expect(await worker.cacheApi.keys()).toEqual([SHELL]);
  });

  it.each(CONTROL_PLANE_ROOTS)(
    "clears stale Space shells and unregisters when the origin becomes a multi-Space %s root",
    async (_name, controlPlaneRoot) => {
      const oldCache = "neha-shell-v7";
      const worker = fakeWorker(async (input) => {
        if (input === "/") {
          return new Response(controlPlaneRoot, {
            status: 200,
            headers: { "content-type": "text/html" },
          });
        }
        return new Response("ok");
      });
      await worker
        .cacheFor(oldCache)
        .put(
          "/",
          new Response(LAST_GOOD, { status: 200, headers: { "content-type": "text/html" } }),
        );

      let installed: Promise<unknown> | undefined;
      worker.handlers.get("install")?.({
        waitUntil: (promise) => {
          installed = promise;
        },
      });
      await installed;
      expect(await worker.cacheFor(oldCache).match("/")).toBeUndefined();

      let activated: Promise<unknown> | undefined;
      worker.handlers.get("activate")?.({
        waitUntil: (promise) => {
          activated = promise;
        },
      });
      await activated;
      expect(worker.unregister).toHaveBeenCalledOnce();
    },
  );

  it.each(CONTROL_PLANE_ROOTS)(
    "retires an active Space worker on `/` refresh when the same build switches to the multi-Space %s root",
    async (_name, controlPlaneRoot) => {
      const worker = fakeWorker(
        async () =>
          new Response(controlPlaneRoot, {
            status: 200,
            headers: { "content-type": "text/html" },
          }),
      );
      await seed(worker);

      const background: Promise<unknown>[] = [];
      let answered: Promise<Response> | undefined;
      worker.handlers.get("fetch")?.({
        request: {
          method: "GET",
          url: "https://space.example.com/",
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
      if (!answered) throw new Error("the worker did not answer the navigation");
      await answered;
      await Promise.all(background);

      expect(await worker.cacheFor(SHELL).match("/")).toBeUndefined();
      expect(worker.unregister).toHaveBeenCalledOnce();
    },
  );
});
