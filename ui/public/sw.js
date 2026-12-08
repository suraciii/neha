/* Neha's installed shell.
 *
 * The Space is the only source of the record, so this worker caches the
 * client shell and nothing behind /api. A navigation goes to the network
 * first and falls back to the last complete shell; a content-named asset is
 * served from the cache first, and a stable name revalidates.
 */

const SHELL = "neha-shell-v7";

// Web Push payloads carry what happened, not a sentence: the device picks the
// words for its own language. The page's locale is not available here.
const COPY = {
  en: {
    finished: "Finished a run.",
    failed: "A run failed.",
    approval: "Needs your approval.",
    credential: "Waits for a credential.",
    question: "Has a question for you.",
    standing_stopped: "A Standing Work you created stopped.",
    title: {
      standing_stopped: "Standing Work stopped",
    },
  },
  zh: {
    finished: "完成了一次运行。",
    failed: "运行失败。",
    approval: "等待你的审批。",
    credential: "等待你提供凭据。",
    question: "有一个问题要问你。",
    standing_stopped: "你创建的 Standing Work 已停止。",
    title: {
      standing_stopped: "Standing Work 已停止",
    },
  },
};

function notificationBody(kind, title, actor) {
  const language = (navigator.language || "").toLowerCase().startsWith("zh") ? "zh" : "en";
  if (kind === "message") {
    const group = typeof title === "string" && title ? title : "Neha";
    const name = typeof actor === "string" && actor.trim() ? actor.trim() : null;
    if (name === null) return group;
    return language === "zh" ? `${name} 在 ${group} 提到了你` : `${name} mentioned you in ${group}`;
  }
  return COPY[language][kind] || "";
}

// A shell is a successful HTML page that carries the app's entry point. A
// proxy error or a maintenance page must never replace the last good shell.
async function isShell(response) {
  if (!response.ok) return false;
  const type = response.headers.get("content-type") || "";
  if (!type.toLowerCase().includes("text/html")) return false;
  const html = await response.clone().text();
  return (
    html.includes('id="root"') && /<script[^>]+src="[^"]*\/assets\/[^"]+\.(?:js|mjs)"/i.test(html)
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
  const fetched = await Promise.all(
    assets.map(async (asset) => {
      const assetResponse = await fetch(asset);
      if (!assetResponse.ok) throw new Error(`cannot cache ${asset}`);
      const type = (assetResponse.headers.get("content-type") || "").toLowerCase();
      if ((asset.endsWith(".js") || asset.endsWith(".mjs")) && !type.includes("javascript")) {
        throw new Error(`${asset} is not JavaScript`);
      }
      if (asset.endsWith(".css") && !type.includes("text/css")) {
        throw new Error(`${asset} is not CSS`);
      }
      return [asset, assetResponse];
    }),
  );
  for (const [asset, assetResponse] of fetched) {
    await cache.put(asset, assetResponse);
  }
  await cache.put("/", response.clone());
}

async function cacheFirst(request) {
  const cached = await caches.match(request);
  if (cached) return cached;
  try {
    const response = await fetch(request);
    if (response.ok) {
      const cache = await caches.open(SHELL);
      await cache.put(request, response.clone());
    }
    return response;
  } catch {
    return new Response("", { status: 504 });
  }
}

async function networkFirst(request) {
  const cache = await caches.open(SHELL);
  try {
    // Revalidate: the server's font and icon max-age would otherwise keep an
    // old stable name for a week.
    const response = await fetch(request, { cache: "no-cache" });
    if (response.ok) await cache.put(request, response.clone());
    return response.ok ? response : ((await cache.match(request)) ?? response);
  } catch {
    return (await cache.match(request)) ?? new Response("", { status: 504 });
  }
}

async function refreshShell(request) {
  try {
    const response = await fetch(request);
    if (await isShell(response)) {
      try {
        await publishShell(response);
      } catch {
        // The last complete shell stays usable until a complete replacement
        // arrives. A failed background refresh must not affect this navigation.
      }
    }
  } catch {
    // Offline or a slow Space: the cached shell is still the answer.
  }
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
      if (!(await isShell(page))) {
        throw new Error("the Space did not serve the shell");
      }
      await publishShell(page);
      await precache(cache, [
        "/boot.css",
        "/boot.js",
        "/manifest.webmanifest",
        "/sprite.svg",
        "/theme-boot.js",
        "/fonts/GeistMono-latin.woff2",
        "/fonts/NotoSansSC-subset.woff2",
        "/fonts/Inter-latin.woff2",
        "/icons/icon-192.png",
        "/icons/icon-512.png",
        "/icons/maskable-512.png",
        "/icons/apple-touch-icon.png",
      ]);
      await self.skipWaiting();
    })(),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    (async () => {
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
// shell: a navigation to one must neither read nor replace the `/` shell cache,
// or a later Space visit would open the wrong client. This set is the one place
// that decision lives.
const TRUSTED_PAGES = new Set(["/admin", "/desktop.html", "/device", "/host.html", "/spaces.html"]);

function isTrustedPage(pathname) {
  const page = pathname.length > 1 && pathname.endsWith("/") ? pathname.slice(0, -1) : pathname;
  return TRUSTED_PAGES.has(page);
}

self.addEventListener("fetch", (event) => {
  const request = event.request;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (url.origin !== location.origin) return;
  // The record, Files, and health answer only from the Space.
  if (url.pathname.startsWith("/api") || url.pathname === "/healthz") return;

  if (request.mode === "navigate") {
    const trustedPage = isTrustedPage(url.pathname);
    // Keep the worker alive for a background refresh without making the
    // navigation wait for it. waitUntil is called while the event is still
    // being dispatched.
    event.waitUntil(
      caches
        .match("/")
        .then((cached) => (cached && !trustedPage ? refreshShell(request) : undefined))
        .catch(() => undefined),
    );
    event.respondWith(
      (async () => {
        const cached = await caches.match("/");
        // A complete cached shell is already usable; refresh it behind this
        // navigation instead of making the reader wait for every entry asset.
        if (cached && !trustedPage) {
          return cached;
        }
        try {
          const response = await fetch(request);
          // The Control-Plane pages are not the Space's shell: caching one
          // would replace the client a later navigation opens.
          if (!trustedPage && (await isShell(response))) {
            try {
              await publishShell(response);
              return response;
            } catch {
              // The candidate is incomplete; the last complete shell is safer.
              return cached ?? response;
            }
          }
          return trustedPage ? response : (cached ?? response);
        } catch {
          return (
            cached ??
            new Response("This Space cannot be reached.", {
              status: 503,
              headers: { "content-type": "text/plain; charset=utf-8" },
            })
          );
        }
      })(),
    );
    return;
  }

  // A content-named asset never changes; a stable name revalidates.
  event.respondWith(
    url.pathname.startsWith("/assets/") ? cacheFirst(request) : networkFirst(request),
  );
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
    body: notificationBody(kind, title, payload.actor),
    data: { url },
    icon: "/icons/icon-192.png",
    badge: "/icons/icon-192.png",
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
