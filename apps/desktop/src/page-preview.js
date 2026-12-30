// Renders Page previews for the Local Space.
//
// The Space never renders HTML itself. While the Local Space runs, this poller
// asks it for pending previews, fetches each Page's HTML through the default
// session (so the User's own cookie authorizes the read), renders it in a
// hidden sandboxed Electron window, and POSTs the PNG back. The renderer runs
// in a dedicated session that serves the HTML from memory over a private
// protocol with the same strict CSP as the Space, blocks every other request,
// never gets Node or a preload bridge, and is always destroyed before a poll
// continues.

const { spaceEndpoints } = require("./generated/endpoints");

/** The in-memory Electron partition the preview renderer runs in. */
const PARTITION = "neha-page-preview";
/** The private in-memory scheme that carries one Page document. */
const PREVIEW_SCHEME = "neha-preview";
/** The host every preview document URL uses. */
const PREVIEW_HOST = "page";
/**
 * The strict CSP the Space serves with Page content, repeated on every
 * in-memory preview response. `sandbox` without `allow-modals` blocks native
 * alert/confirm/prompt/print dialogs; `default-src 'none'` blocks external
 * network and script loads.
 */
const PREVIEW_CSP =
  "default-src 'none'; sandbox allow-scripts; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; object-src 'none'; base-uri 'none'; form-action 'none'";

/**
 * HTML documents served by the private protocol, keyed by one render token.
 *
 * The Electron partition is shared by every poller in this process, so the
 * protocol handler and this registry live at module scope; a restarted Local
 * Space reuses the already-registered handler instead of registering it twice.
 */
/** @typedef {{ page: string, version: number, content_url: string }} PendingPage */
/** @typedef {{ setTimeout: (callback: () => void, milliseconds: number) => any, clearTimeout: (id: any) => void }} PreviewTimers */
/** @typedef {{ controller: AbortController, timer: any }} PreviewRender */

/** @type {Map<string, string>} */
const previewDocuments = new Map();
let nextPreviewDocument = 0;
/** Prepared preview sessions; Electron returns the same session for a partition. */
/** @type {WeakMap<object, Promise<any>>} */
const preparedPreviewSessions = new WeakMap();

/**
 * Serves one preview document from memory with the strict Page CSP.
 * @param {{ url?: unknown } | null | undefined} request
 */
function previewProtocolResponse(request) {
  const url = typeof request?.url === "string" ? request.url : "";
  let target;
  try {
    target = new URL(url);
  } catch {
    return new Response("not found", { status: 404 });
  }
  const token = decodeURIComponent(target.pathname.replace(/^\//, ""));
  const html = target.hostname === PREVIEW_HOST ? previewDocuments.get(token) : undefined;
  if (typeof html !== "string") {
    return new Response("not found", { status: 404 });
  }
  return new Response(html, {
    status: 200,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "content-security-policy": PREVIEW_CSP,
    },
  });
}

/**
 * Registers the protocol and fences on a fresh Electron session, once.
 * @param {any} created
 * @returns {Promise<any>}
 */
async function registerPreviewSession(created) {
  // The HTML is served from memory, so a legal 2 MiB Page never hits
  // Chromium's data: URL length limit, and the response carries the same
  // strict CSP the Space sends with Page content. A session that already has
  // the scheme handled keeps its existing handler.
  const handled =
    typeof created.protocol.isProtocolHandled === "function" &&
    created.protocol.isProtocolHandled(PREVIEW_SCHEME);
  if (!handled) {
    created.protocol.handle(PREVIEW_SCHEME, previewProtocolResponse);
  }
  // Every network path points at an unreachable local proxy; the only document
  // the renderer can load is the one served above. Await the proxy before any
  // loadURL so the first document never races the network fence.
  if (typeof created.setProxy === "function") {
    try {
      await created.setProxy({ proxyRules: "socks5://127.0.0.1:9" });
    } catch {}
  }
  // The preview is untrusted Page HTML: grant it no device permissions.
  if (typeof created.setPermissionRequestHandler === "function") {
    created.setPermissionRequestHandler(
      (
        /** @type {any} */ _contents,
        /** @type {any} */ _permission,
        /** @type {(allowed: boolean) => void} */ callback,
      ) => {
        callback(false);
      },
    );
  }
  if (typeof created.setPermissionCheckHandler === "function") {
    created.setPermissionCheckHandler(() => false);
  }
  // Everything this renderer may load lives inline in the document served
  // over the private protocol. Any attempt to reach the network, the
  // filesystem, or another scheme is cancelled before it leaves the process.
  created.webRequest.onBeforeRequest(
    { urls: ["<all_urls>"] },
    (
      /** @type {{ url?: unknown } | null | undefined} */ details,
      /** @type {(response: { cancel: boolean }) => void} */ callback,
    ) => {
      const url = typeof details?.url === "string" ? details.url : "";
      const allowed =
        url.startsWith(`${PREVIEW_SCHEME}://${PREVIEW_HOST}/`) || url.startsWith("data:");
      callback({ cancel: !allowed });
    },
  );
  return created;
}

/**
 * Prepares the shared preview session for one poller.
 *
 * Electron returns the same session for a partition within one process, so
 * protocol registration, request interception, and permission fences run
 * once; a restarted poller awaits the same prepared session and reuses the
 * shared document registry.
 */
/**
 * @param {any} session
 * @returns {Promise<any>}
 */
async function preparePreviewSession(session) {
  if (typeof session?.fromPartition !== "function") {
    throw new Error("the preview session is unavailable");
  }
  const created = session.fromPartition(PARTITION);
  const existing = preparedPreviewSessions.get(created);
  if (existing) return existing;
  if (typeof created?.webRequest?.onBeforeRequest !== "function") {
    throw new Error("the preview session cannot block network requests");
  }
  if (typeof created?.protocol?.handle !== "function") {
    throw new Error("the preview session cannot serve the preview protocol");
  }
  const ready = registerPreviewSession(created);
  preparedPreviewSessions.set(created, ready);
  try {
    return await ready;
  } catch (error) {
    if (preparedPreviewSessions.get(created) === ready) {
      preparedPreviewSessions.delete(created);
    }
    throw error;
  }
}
/** Keep fast errors and older Spaces that ignore wait_ms from spinning. */
const POLL_INTERVAL_MS = 1_000;
const POLL_WAIT_MS = 25_000;
/** How long one Page may take to fetch, render, and upload. */
const RENDER_TIMEOUT_MS = 5_000;
/** How long one pending-list read may take. */
const POLL_TIMEOUT_MS = POLL_WAIT_MS + 4_000;
/** A short paint settle before the page is captured. */
const SETTLE_MS = 100;
/** One failed Page version waits this long before it is rendered again. */
const FAILURE_BACKOFF_MS = 30_000;
/** The fixed CSS-pixel width and height one preview renders at. */
const VIEW_WIDTH = 1080;
const VIEW_HEIGHT = 1350;
/** The largest HTML document a Page may carry, matching the Space's Page cap. */
const MAX_HTML_BYTES = 2 * 1024 * 1024;
/** The largest PNG preview the Space accepts. */
const MAX_PNG_BYTES = 2 * 1024 * 1024;

/**
 * Stops a hidden window without letting a teardown error escape the poller.
 * @param {any} window
 */
function destroyWindow(window) {
  if (!window) return;
  try {
    window.webContents?.stop?.();
  } catch {}
  try {
    if (typeof window.isDestroyed === "function" && window.isDestroyed()) return;
    window.destroy?.();
  } catch {}
}

/**
 * Runs one promise against the render deadline.
 * @template T
 * @param {Promise<T> | T} promise
 * @param {AbortSignal} signal
 * @returns {Promise<T>}
 */
async function withAbort(promise, signal) {
  // Attach a rejection handler before deciding the race: when the deadline
  // already fired, or wins later, the losing promise must not surface as an
  // unhandledRejection in the main process.
  const guarded = /** @type {{ catch?: (handler: () => void) => void } | null | undefined} */ (
    promise
  );
  if (guarded && typeof guarded.catch === "function") guarded.catch(() => {});
  if (signal.aborted) throw new Error("the Page preview timed out");
  return new Promise((resolve, reject) => {
    const onAbort = () => reject(new Error("the Page preview timed out"));
    signal.addEventListener("abort", onAbort, { once: true });
    Promise.resolve(promise).then(
      (value) => {
        signal.removeEventListener("abort", onAbort);
        resolve(value);
      },
      (error) => {
        signal.removeEventListener("abort", onAbort);
        reject(error);
      },
    );
  });
}

/**
 * Waits for the paint settle unless the render deadline arrives first.
 * @param {number} milliseconds
 * @param {AbortSignal} signal
 * @param {PreviewTimers} timers
 * @returns {Promise<void>}
 */
function settle(milliseconds, signal, timers) {
  if (milliseconds <= 0) return Promise.resolve();
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(new Error("the Page preview timed out"));
      return;
    }
    /** @type {any} */
    let timer = null;
    const onAbort = () => {
      if (timer !== null) timers.clearTimeout(timer);
      reject(new Error("the Page preview timed out"));
    };
    timer = timers.setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve(undefined);
    }, milliseconds);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

/**
 * Keeps only well-formed pending rows from the Space.
 * @param {any} body
 */
function pendingPages(body) {
  if (!body || !Array.isArray(body.pages)) return [];
  const pages = body.pages.filter(
    (/** @type {Record<string, unknown> | null | undefined} */ item) =>
      item &&
      typeof item.page === "string" &&
      item.page !== "" &&
      typeof item.version === "number" &&
      Number.isInteger(item.version) &&
      item.version >= 0 &&
      typeof item.content_url === "string",
  );
  return /** @type {PendingPage[]} */ (pages);
}

/**
 * Creates a Local Space Page preview poller.
 *
 * @param {any} [options]
 * @returns {any}
 */
function createPagePreviewPoller(options = {}) {
  const {
    origin,
    session = null,
    BrowserWindow = null,
    createWindow = null,
    log = () => {},
  } = options;
  if (typeof origin !== "string" || origin === "") {
    throw new Error("Page previews need a Local Space origin");
  }
  const base = new URL(origin);
  if (base.protocol !== "http:" && base.protocol !== "https:") {
    throw new Error("Page previews need an HTTP Local Space origin");
  }
  const originUrl = base.origin;
  const fetch = options.fetch ?? session?.defaultSession?.fetch?.bind(session.defaultSession);
  if (typeof fetch !== "function") {
    throw new Error("Page previews need a fetch function");
  }
  /** @type {((options: any) => any) | null} */
  const makeWindow =
    typeof createWindow === "function"
      ? createWindow
      : typeof BrowserWindow === "function"
        ? (/** @type {any} */ windowOptions) => new BrowserWindow(windowOptions)
        : null;
  /** @type {PreviewTimers} */
  const timers = {
    setTimeout: options.setTimeout ?? globalThis.setTimeout,
    clearTimeout: options.clearTimeout ?? globalThis.clearTimeout,
  };
  const now = options.now ?? (() => Date.now());
  const pollIntervalMs = options.pollIntervalMs ?? POLL_INTERVAL_MS;
  const renderTimeoutMs = options.renderTimeoutMs ?? RENDER_TIMEOUT_MS;
  const pollTimeoutMs = options.pollTimeoutMs ?? POLL_TIMEOUT_MS;
  const settleMs = options.settleMs ?? SETTLE_MS;
  const backoffMs = options.backoffMs ?? FAILURE_BACKOFF_MS;
  const maxHtmlBytes = options.maxHtmlBytes ?? MAX_HTML_BYTES;
  const maxPngBytes = options.maxPngBytes ?? MAX_PNG_BYTES;
  const width = options.width ?? VIEW_WIDTH;
  const height = options.height ?? VIEW_HEIGHT;
  const AbortControllerImpl = options.AbortController ?? globalThis.AbortController;

  let running = false;
  let stopped = false;
  /** @type {any} */
  let nextPoll = null;
  /** @type {AbortController | null} */
  let activePoll = null;
  /** @type {PreviewRender | null} */
  let activeRender = null;
  /** Failure times by `page:version`, pruned as each backoff window passes. */
  const failures = new Map();

  /** Options every hidden preview window is built with. */
  /** @param {any} preview */
  function windowOptions(preview) {
    return {
      show: false,
      width,
      height,
      frame: false,
      useContentSize: true,
      backgroundColor: "#ffffff",
      paintWhenInitiallyHidden: true,
      webPreferences: {
        session: preview,
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        javascript: true,
        backgroundThrottling: false,
        webSecurity: true,
      },
    };
  }

  function pruneFailures() {
    const at = now();
    for (const [key, failedAt] of failures) {
      if (at - failedAt >= backoffMs) failures.delete(key);
    }
  }

  /** Starts the one render deadline; the window teardown lives in `finally`. */
  /** @returns {PreviewRender} */
  function beginRender() {
    const controller = new AbortControllerImpl();
    /** @type {PreviewRender} */
    const render = { controller, timer: null };
    render.timer = timers.setTimeout(() => {
      try {
        controller.abort();
      } catch {}
    }, renderTimeoutMs);
    activeRender = render;
    return render;
  }

  /** @param {PreviewRender} render */
  function endRender(render) {
    if (render.timer !== null) {
      timers.clearTimeout(render.timer);
      render.timer = null;
    }
    if (activeRender === render) activeRender = null;
  }

  /** Fetches a pending Page's HTML and renders it to a PNG. */
  /** @param {PendingPage} item @param {PreviewRender} render */
  async function renderPage(item, render) {
    const signal = render.controller.signal;
    const target = new URL(item.content_url, originUrl);
    if (target.origin !== originUrl) {
      throw new Error("the Page preview content is outside the Local Space");
    }
    if (
      target.pathname !== spaceEndpoints.pagesByPageContent(item.page) ||
      target.searchParams.get("v") !== String(item.version)
    ) {
      throw new Error("the Page preview content does not match its Page version");
    }
    const response = await fetch(target.href, {
      method: "GET",
      redirect: "error",
      signal,
    });
    if (!response || !response.ok) {
      throw new Error(`the Page content was refused (${response?.status ?? "no response"})`);
    }
    const html = await withAbort(response.text(), signal);
    if (Buffer.byteLength(html, "utf8") > maxHtmlBytes) {
      throw new Error("the Page content is too large");
    }
    let hidden = null;
    let documentToken = null;
    try {
      const preview = await withAbort(preparePreviewSession(session), signal);
      hidden = /** @type {(options: any) => any} */ (makeWindow)(windowOptions(preview));
      if (!hidden || !hidden.webContents) {
        throw new Error("the Page preview window is unavailable");
      }
      const contents = hidden.webContents;
      if (typeof contents.setAudioMuted === "function") {
        contents.setAudioMuted(true);
      }
      // WebRTC's non-proxied UDP path is disabled per WebContents (Electron
      // does not expose this policy on Session), before the first load.
      if (typeof contents.setWebRTCIPHandlingPolicy === "function") {
        contents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
      }
      if (typeof contents.setWindowOpenHandler === "function") {
        contents.setWindowOpenHandler(() => ({ action: "deny" }));
      }
      // A Page never navigates away from its own document; external URI
      // schemes and nested data: navigations are refused outright.
      const blockNavigation = (/** @type {any} */ event) => {
        if (event && typeof event.preventDefault === "function") event.preventDefault();
      };
      if (typeof contents.on === "function") {
        contents.on("will-navigate", blockNavigation);
        contents.on("will-redirect", blockNavigation);
      }
      const loaded = new Promise((resolve, reject) => {
        contents.once("did-finish-load", resolve);
        contents.once(
          "did-fail-load",
          (
            /** @type {any} */ _event,
            /** @type {any} */ _code,
            /** @type {any} */ _description,
            /** @type {any} */ _url,
            /** @type {any} */ isMainFrame,
          ) => {
            if (isMainFrame === false) return;
            reject(new Error("the Page failed to load"));
          },
        );
        contents.once("render-process-gone", () => reject(new Error("the Page renderer exited")));
      });
      loaded.catch(() => {});
      documentToken = `${item.page}:${item.version}:${++nextPreviewDocument}`;
      previewDocuments.set(documentToken, html);
      const documentUrl = `${PREVIEW_SCHEME}://${PREVIEW_HOST}/${encodeURIComponent(documentToken)}`;
      const loading = contents.loadURL(documentUrl);
      loading.catch(() => {});
      await withAbort(Promise.all([loading, loaded]), signal);
      await settle(settleMs, signal, timers);
      if (signal.aborted) throw new Error("the Page preview timed out");
      const image = await withAbort(contents.capturePage({ x: 0, y: 0, width, height }), signal);
      if (!image || typeof image.toPNG !== "function") {
        throw new Error("the Page preview returned no image");
      }
      let png = Buffer.from(image.toPNG());
      if (png.length > maxPngBytes) {
        if (typeof image.resize !== "function") {
          throw new Error("the Page preview image is too large");
        }
        // One lower-resolution retry keeps dense Pages usable.
        const smaller = image.resize({ width: Math.max(1, Math.floor(width / 2)) });
        png = Buffer.from(smaller.toPNG());
      }
      if (png.length === 0) {
        throw new Error("the Page preview image is empty");
      }
      if (png.length > maxPngBytes) {
        throw new Error("the Page preview image is too large");
      }
      return png;
    } finally {
      if (documentToken !== null) {
        previewDocuments.delete(documentToken);
      }
      destroyWindow(hidden);
    }
  }

  /** Returns one rendered PNG to the Space for the pending Page version. */
  /** @param {PendingPage} item @param {Buffer} png @param {AbortSignal} signal */
  async function uploadPreview(item, png, signal) {
    const url = `${originUrl}${spaceEndpoints.pagePreviewsByPage(item.page)}?version=${encodeURIComponent(String(item.version))}`;
    const response = await fetch(url, {
      method: "POST",
      headers: { "content-type": "image/png" },
      body: png,
      redirect: "error",
      signal,
    });
    if (!response || !response.ok) {
      throw new Error(`the Page preview upload was refused (${response?.status ?? "no response"})`);
    }
  }

  /** @param {PendingPage} item */
  async function renderAndUpload(item) {
    const render = beginRender();
    try {
      const png = await renderPage(item, render);
      await uploadPreview(item, png, render.controller.signal);
    } finally {
      endRender(render);
    }
  }

  /** Asks the Space for pending previews and renders each one in turn. */
  async function pollOnce() {
    if (activePoll || stopped) return false;
    if (nextPoll !== null) {
      timers.clearTimeout(nextPoll);
      nextPoll = null;
    }
    const started = now();
    const deadline = new AbortControllerImpl();
    activePoll = deadline;
    let succeeded = false;
    try {
      pruneFailures();
      const timer = timers.setTimeout(() => deadline.abort(), pollTimeoutMs);
      let body;
      try {
        const response = await fetch(
          `${originUrl}${spaceEndpoints.pagePreviewsPending}?wait_ms=${POLL_WAIT_MS}`,
          {
            method: "GET",
            headers: { accept: "application/json" },
            redirect: "error",
            signal: deadline.signal,
          },
        );
        if (!response || !response.ok) return false;
        body = await response.json();
      } catch (error) {
        if (deadline.signal.aborted) return false;
        log(
          `Page previews are unavailable: ${/** @type {{ message?: string }} */ (error)?.message ?? error}`,
        );
        return false;
      } finally {
        timers.clearTimeout(timer);
      }
      if (deadline.signal.aborted) return false;
      for (const item of pendingPages(body)) {
        if (deadline.signal.aborted) return false;
        const key = `${item.page}:${item.version}`;
        if (failures.has(key)) continue;
        try {
          await renderAndUpload(item);
          failures.delete(key);
        } catch (error) {
          failures.set(key, now());
          log(
            `Page preview failed for ${item.page}: ${/** @type {{ message?: string }} */ (error)?.message ?? error}`,
          );
        }
      }
      if (deadline.signal.aborted) return false;
      succeeded = true;
      return true;
    } finally {
      activePoll = null;
      if (running) {
        // Failed polls always back off for `pollIntervalMs`, even when the
        // failure took longer than one interval (e.g. a slow 503 or timeout).
        const delay = succeeded ? Math.max(0, pollIntervalMs - (now() - started)) : pollIntervalMs;
        nextPoll = timers.setTimeout(pollQuietly, delay);
      }
    }
  }

  function start() {
    if (running) return api;
    stopped = false;
    running = true;
    pollQuietly();
    return api;
  }

  function pollQuietly() {
    pollOnce().catch((error) => {
      log(
        `Page preview polling failed: ${/** @type {{ message?: string }} */ (error)?.message ?? error}`,
      );
    });
  }

  function stop() {
    stopped = true;
    running = false;
    activePoll?.abort();
    if (nextPoll !== null) {
      timers.clearTimeout(nextPoll);
      nextPoll = null;
    }
    if (activeRender) {
      const render = activeRender;
      activeRender = null;
      if (render.timer !== null) {
        timers.clearTimeout(render.timer);
        render.timer = null;
      }
      try {
        render.controller.abort();
      } catch {}
    }
  }

  const api = {
    start,
    stop,
    pollOnce,
    available: true,
    get running() {
      return running;
    },
  };
  return api;
}

/**
 * Starts Page preview polling for one Local Space origin.
 *
 * Returns an inert handle when the shell has no Electron session or window to
 * render with, so headless tests and non-Electron contexts stay quiet.
 *
 * @param {string} origin
 * @param {any} [deps]
 * @returns {any}
 */
function startPagePreviews(origin, deps = {}) {
  const fetch = deps.fetch ?? deps.session?.defaultSession?.fetch;
  const ready =
    typeof origin === "string" &&
    origin !== "" &&
    typeof fetch === "function" &&
    typeof deps.session?.fromPartition === "function" &&
    (typeof deps.createWindow === "function" || typeof deps.BrowserWindow === "function");
  if (!ready) {
    return {
      start() {
        return this;
      },
      stop() {},
      pollOnce: async () => false,
      available: false,
      running: false,
    };
  }
  const poller = createPagePreviewPoller({ ...deps, origin });
  poller.start();
  return poller;
}

module.exports = {
  FAILURE_BACKOFF_MS,
  MAX_HTML_BYTES,
  MAX_PNG_BYTES,
  POLL_INTERVAL_MS,
  PREVIEW_CSP,
  PREVIEW_SCHEME,
  createPagePreviewPoller,
  startPagePreviews,
  withAbort,
};
