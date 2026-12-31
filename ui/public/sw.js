/* Neha's installed shell.
 *
 * The Space is the only source of the record, so this worker caches the
 * client shell and nothing behind /api. A navigation goes to the network
 * first and falls back to the last complete shell; content-named assets,
 * fonts, and icons are served from the cache first (bump `SHELL` when a
 * stable font or icon file changes), while dynamic shell files such as
 * `/manifest.webmanifest` revalidate against the Space.
 */

const SHELL = "neha-shell-v13";
// Network-first navigations fall back to a complete cached shell when a Space
// does not answer promptly (for example on a stalled link or captive portal),
// while healthy networks always open the Space's current build immediately.
const NAVIGATION_TIMEOUT_MS = 2500;
let retiredForHostRoot = false;

// Web Push payloads carry what happened, not a sentence: the device picks the
// words for its own language. The page's locale is not available here.
const COPY = {
  en: {
    finished: "Finished.",
    failed: "Could not finish.",
    approval: "Needs your approval.",
    credential: "Needs a credential.",
    question: "Has a question for you.",
    control_request: "Waiting for you to take control.",
    automation_stopped: "An Automation you created stopped.",
    computer_update: "A Computer needs an update.",
    summon_decision: "Needs your decision.",
    summon_advice: "Wants your input.",
    summon_material: "Needs information from you.",
    summon_review: "Ready for your review.",
    summon: "Waiting for your reply.",
    summon_aggregate: "{N} more items need you.",
    summon_aggregate_one: "1 more item needs you.",
    announcement: "Someone mentioned everyone.",
    title: {
      automation_stopped: "Automation stopped",
      computer_update: "Computer update",
    },
  },
  zh: {
    finished: "已完成。",
    failed: "未能完成。",
    approval: "需要你的审批。",
    credential: "需要你提供凭证。",
    question: "有问题想问你。",
    control_request: "请求你控制屏幕。",
    automation_stopped: "你创建的自动化已停止。",
    computer_update: "有一台电脑需要更新。",
    summon_decision: "需要你的决定。",
    summon_advice: "想听听你的意见。",
    summon_material: "需要你提供资料。",
    summon_review: "请你查看确认。",
    summon: "在等你回复。",
    summon_aggregate: "还有 {N} 项等你处理。",
    announcement: "有人提到了所有人。",
    title: {
      automation_stopped: "自动化已停止",
      computer_update: "电脑更新",
    },
  },
};

function notificationBody(kind, actor, count) {
  const language = (navigator.language || "").toLowerCase().startsWith("zh") ? "zh" : "en";
  if (kind === "message") {
    const name = typeof actor === "string" && actor.trim() ? actor.trim() : null;
    if (name === null) return language === "zh" ? "有人提到了你。" : "Someone mentioned you.";
    return language === "zh" ? `${name} 提到了你。` : `${name} mentioned you.`;
  }
  if (kind === "computer_update") {
    const name = typeof actor === "string" && actor.trim() ? actor.trim() : null;
    if (name === null) return COPY[language].computer_update;
    return language === "zh" ? `${name} 需要更新 Neha。` : `${name} needs a Neha update.`;
  }
  if (kind === "announcement") {
    const name = typeof actor === "string" && actor.trim() ? actor.trim() : null;
    if (name === null) return COPY[language].announcement;
    return language === "zh" ? `${name} 提到了所有人。` : `${name} mentioned everyone.`;
  }
  if (kind === "summon_aggregate") {
    const total =
      typeof count === "number" && Number.isFinite(count) && count > 0 ? Math.floor(count) : 1;
    if (language === "en" && total === 1) return COPY.en.summon_aggregate_one;
    return COPY[language].summon_aggregate.replace("{N}", String(total));
  }
  const normalized = kind === "takeover" ? "control_request" : kind;
  const copy = COPY[language][normalized];
  if (typeof copy === "string") return copy;
  if (typeof kind === "string" && kind.startsWith("summon")) return COPY[language].summon;
  return "";
}

// A Host root page belongs to a multi-Space Control Plane origin rather than a
// Space shell. When an origin switches from single-Space to multi-Space, any
// previously installed Space worker must clear its cached Space shells and
// unregister instead of failing updates and trapping browsers on stale HTML.
// The page is the Console now, so both the current `console-page` marker and
// the older `host-page` one count, with either entry script name: a rolling
// deployment must recognize the page it finds.
async function isHostRoot(response) {
  if (!response.ok) return false;
  const type = response.headers.get("content-type") || "";
  if (!type.toLowerCase().includes("text/html")) return false;
  const html = await response.clone().text();
  return (
    /class="[^"]*\b(?:console|host)-page\b[^"]*"/.test(html) &&
    html.includes('id="root"') &&
    /<script[^>]+src="[^"]*\/assets\/(?:console|host)[^"]*\.(?:js|mjs)"/i.test(html)
  );
}

async function clearShellCaches() {
  const names = await caches.keys();
  await Promise.all(
    names.filter((name) => name.startsWith("neha-shell-")).map((name) => caches.delete(name)),
  );
}

function unreachableSpace() {
  return new Response("This Space cannot be reached.", {
    status: 503,
    headers: { "content-type": "text/plain; charset=utf-8" },
  });
}

// A shell is a successful HTML page that carries the app's entry point. A
// proxy error or a maintenance page must never replace the last good shell.
async function isShell(response) {
  if (!response.ok) return false;
  const type = response.headers.get("content-type") || "";
  if (!type.toLowerCase().includes("text/html")) return false;
  const html = await response.clone().text();
  // The Host pages carry #root and an entry script too, so the Space's own
  // build marker is what says this response may replace the `/` shell.
  return (
    html.includes('name="neha-client" content="space"') &&
    html.includes('id="root"') &&
    /<script[^>]+src="[^"]*\/assets\/[^"]+\.(?:js|mjs)"/i.test(html)
  );
}

async function publishShell(response) {
  const html = await response.clone().text();
  const assets = [
    ...new Set([...html.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map((match) => match[1])),
  ];
  if (!assets.some((asset) => asset.endsWith(".js") || asset.endsWith(".mjs"))) {
    throw new Error("the shell has no entry script");
  }
  const cache = await caches.open(SHELL);
  const missing = [];
  for (const asset of assets) {
    if (!(await cache.match(asset))) missing.push(asset);
  }
  const fetched = await Promise.all(
    missing.map(async (asset) => {
      const assetResponse = await fetch(asset);
      if (!assetResponse.ok) throw new Error(`cannot cache ${asset}`);
      const type = (assetResponse.headers.get("content-type") || "").toLowerCase();
      if ((asset.endsWith(".js") || asset.endsWith(".mjs")) && !type.includes("javascript")) {
        throw new Error(`${asset} is not JavaScript`);
      }
      if (asset.endsWith(".css") && !type.includes("text/css")) {
        throw new Error(`${asset} is not CSS`);
      }
      if (asset.endsWith(".svg") && !type.includes("svg")) {
        throw new Error(`${asset} is not SVG`);
      }
      return [asset, assetResponse];
    }),
  );
  for (const [asset, assetResponse] of fetched) {
    await cache.put(asset, assetResponse);
  }
  const existing = await cache.match("/");
  const existingHtml = existing ? await existing.clone().text() : null;
  if (existingHtml !== html) {
    await cache.put("/", response.clone());
  }
}

// Runtime caching is optional. A full cache must not hide a successful
// download. Installation still requires a complete shell in publishShell.
async function remember(request, response) {
  try {
    const cache = await caches.open(SHELL);
    await cache.put(request, response.clone());
  } catch {
    // Return the network response even when storage is unavailable.
  }
}

async function cacheFirst(request) {
  const cached = await caches.match(request);
  if (cached) return cached;
  try {
    const response = await fetch(request);
    if (response.ok) await remember(request, response);
    return response;
  } catch {
    return new Response("", { status: 504 });
  }
}

async function networkFirst(request) {
  let response;
  try {
    // Revalidate dynamic shell files such as `/manifest.webmanifest` directly
    // against the Space so a Space rename takes effect immediately.
    response = await fetch(request, { cache: "no-cache" });
  } catch {
    response = new Response("", { status: 504 });
  }
  if (response.ok) {
    await remember(request, response);
    return response;
  }
  const cache = await caches.open(SHELL);
  return (await cache.match(request)) ?? response;
}

async function precache(cache, paths) {
  await Promise.allSettled(
    paths.map(async (path) => {
      const response = await fetch(path, { cache: "no-cache" });
      if (response.ok) await cache.put(path, response);
    }),
  );
}

self.addEventListener("install", (event) => {
  event.waitUntil(
    (async () => {
      const cache = await caches.open(SHELL);
      // A failed update must not activate and delete the last working cache.
      const page = await fetch("/", { cache: "no-cache" });
      if (await isHostRoot(page)) {
        retiredForHostRoot = true;
        await clearShellCaches();
        await self.skipWaiting();
        return;
      }
      if (!(await isShell(page))) {
        throw new Error("the Space did not serve the shell");
      }
      await publishShell(page);
      await precache(cache, [
        "/manifest.webmanifest",
        "/fonts/GeistMono-latin.woff2",
        "/fonts/NehaSansSC-Regular-core.woff2",
        "/fonts/NehaSansSC-Medium-core.woff2",
        "/fonts/NehaSansSC-SemiBold-core.woff2",
        "/fonts/Inter-latin.woff2",
        "/favicon.ico",
        "/icons/icon-192.png",
        "/icons/icon-512.png",
        "/icons/maskable-512.png?v=2",
        "/icons/monochrome-512.png",
        "/icons/apple-touch-icon.png?v=2",
        "/icons/badge-192.png",
        "/icons/favicon-32.png",
        "/icons/neha-mark.png",
      ]);
      await self.skipWaiting();
    })(),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    (async () => {
      if (retiredForHostRoot) {
        await clearShellCaches();
        await self.registration.unregister?.();
        return;
      }
      // Activation runs only after a successful install, but a worker with no
      // published shell must never delete the last working cache.
      const cache = await caches.open(SHELL);
      if (!(await cache.match("/"))) return;
      const names = await caches.keys();
      await Promise.all(
        names
          .filter((name) => name.startsWith("neha-shell-") && name !== SHELL)
          .map((name) => caches.delete(name)),
      );
      await self.clients.claim();
    })(),
  );
});

// Control-Plane entry pages share this origin, but none of them is the Space's
// shell: the Console router and the auth handoff own those responses, and a
// cached shell must never stand in for one. They also normalize trailing
// slashes the way the Console route does (every trailing slash is ignored).
const SERVER_PAGES = new Set([
  "/account",
  "/admin",
  "/connect",
  "/console",
  "/console.html",
  "/desktop.html",
  "/device",
  "/host.html",
  "/invite",
  "/login",
  "/register",
  "/reset",
  "/setup",
  "/space-invite",
  "/spaces.html",
  "/your-spaces",
]);

function serverOwned(pathname) {
  const page = pathname.replace(/\/+$/, "") || "/";
  return (
    SERVER_PAGES.has(page) ||
    page === "/console" ||
    page.startsWith("/console/") ||
    page === "/admin" ||
    page.startsWith("/admin/") ||
    page === "/__auth" ||
    page.startsWith("/__auth/")
  );
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (url.origin !== location.origin) return;
  // The record, Files, and health answer only from the Space.
  if (url.pathname.startsWith("/api") || url.pathname === "/healthz") return;

  if (request.mode === "navigate") {
    // A page the server owns is answered by the server alone: the worker never
    // consults or fills the `/` shell cache for it, so neither an online cache
    // hit nor an offline fallback can open the wrong client.
    if (serverOwned(url.pathname)) return;
    // Signing in lands here from the other origin's handoff. A cached shell
    // may predate the session and carry the signed-out title, so this one
    // navigation reads the network first and republishes the fresh shell.
    if (url.searchParams.get("auth") === "ok") {
      event.respondWith(
        (async () => {
          const cached = await caches.match("/");
          try {
            const response = await fetch(request);
            if (await isShell(response)) {
              try {
                await publishShell(response);
              } catch {
                // The previous shell stays usable if its replacement is incomplete.
              }
              return response;
            }
            return cached ?? response;
          } catch {
            return cached ?? unreachableSpace();
          }
        })(),
      );
      return;
    }
    // Network-first with bounded timeout fallback: an online navigation always
    // opens the Space's current shell on the first visit, while offline or
    // stalled networks fall back cleanly to the last complete cached shell.
    const networkOutcome = (async () => {
      try {
        const response = await fetch(request);
        if (url.pathname === "/" && (await isHostRoot(response))) {
          await clearShellCaches();
          await self.registration.unregister?.();
          return { kind: "host-root", response };
        }
        if (await isShell(response)) {
          try {
            await publishShell(response);
            return { kind: "shell", response };
          } catch {
            // The candidate is incomplete; keep the last complete shell.
            return { kind: "fallback", response };
          }
        }
        return { kind: "fallback", response };
      } catch {
        return { kind: "offline", response: null };
      }
    })();
    event.waitUntil(networkOutcome.catch(() => undefined));
    event.respondWith(
      (async () => {
        const cached = await caches.match("/");
        if (!cached) {
          const outcome = await networkOutcome;
          return outcome.response ?? unreachableSpace();
        }
        let timer = null;
        const raced =
          typeof setTimeout === "function"
            ? await Promise.race([
                networkOutcome.then((outcome) => {
                  if (timer !== null && typeof clearTimeout === "function") clearTimeout(timer);
                  return outcome;
                }),
                new Promise((resolve) => {
                  timer = setTimeout(() => {
                    resolve({ kind: "timeout", response: null });
                  }, NAVIGATION_TIMEOUT_MS);
                }),
              ])
            : await networkOutcome;
        if (raced.kind === "timeout") {
          return cached;
        }
        if (raced.kind === "host-root" || raced.kind === "shell") {
          return raced.response;
        }
        return cached;
      })(),
    );
    return;
  }

  // Content-named assets, fonts, and icons (including `/icons/chat-die/*`
  // motion atlases) serve from cache first; dynamic shell files such as
  // `/manifest.webmanifest` revalidate against the Space.
  const cacheableStatic =
    url.pathname.startsWith("/assets/") ||
    url.pathname.startsWith("/fonts/") ||
    url.pathname.startsWith("/icons/") ||
    url.pathname === "/favicon.ico";
  event.respondWith(cacheableStatic ? cacheFirst(request) : networkFirst(request));
});

self.addEventListener("push", (event) => {
  let payload = {};
  try {
    payload = event.data ? event.data.json() : {};
  } catch {
    payload = {};
  }
  const state = self.registration;
  const kind = typeof payload.kind === "string" ? payload.kind : "";
  const language = (navigator.language || "").toLowerCase().startsWith("zh") ? "zh" : "en";
  const title =
    COPY[language].title?.[kind] ??
    (typeof payload.title === "string" && payload.title ? payload.title : "Neha");
  const url = typeof payload.url === "string" && payload.url.startsWith("/") ? payload.url : "/";
  const options = {
    body: notificationBody(kind, payload.actor, payload.count),
    data: { url },
    icon: "/icons/icon-192.png",
    badge: "/icons/badge-192.png",
  };
  if (typeof payload.tag === "string" && payload.tag) {
    options.tag = payload.tag;
    options.renotify = true;
  }
  event.waitUntil(state.showNotification(title, options));
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const stored =
    event.notification.data && typeof event.notification.data.url === "string"
      ? event.notification.data.url
      : "/";
  const url = new URL(stored, self.location.origin);
  if (url.origin !== self.location.origin) return;
  event.waitUntil(
    (async () => {
      const windows = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
      for (const window of windows) {
        if (!("focus" in window)) continue;
        try {
          await window.focus();
        } catch {
          continue;
        }
        if ("navigate" in window) {
          try {
            const navigated = await window.navigate(url.href);
            if (navigated) {
              try {
                if ("focus" in navigated) await navigated.focus();
              } catch {
                // The page is already at the right place.
              }
              return;
            }
          } catch {
            // The window may have gone away; fall back to a new one.
          }
        }
        if (self.clients.openWindow) await self.clients.openWindow(url.href);
        return;
      }
      if (self.clients.openWindow) await self.clients.openWindow(url.href);
    })(),
  );
});
