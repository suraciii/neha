// The desktop shell's windows, views, and navigation.
//
// One window hosts a view per page: the launcher, a Space, the picker, and the
// deployment root. This module owns their geometry, which one is attached, what
// each may navigate to, and the window title and tray attention the pages drive.
// It reaches the local-Space and Computer domains through the shared ctx.

const { buildContextMenuTemplate } = require("./context-menu");
const { CHANNELS } = require("./ipc-channels");
const { messages: desktopMessages, validLocale } = require("./i18n");
const defaultSelection = require("./selection");
const { formatSpaceTitle } = require("./title");

/** The DOM event a Space page hears when the window hides to its tray or Dock. */
const WINDOW_HIDDEN_EVENT = "neha:window-hidden";
/** The script that tells one Space page the window is hidden. */
const WINDOW_HIDDEN_SCRIPT = `window.dispatchEvent(new Event(${JSON.stringify(WINDOW_HIDDEN_EVENT)}))`;
const LIGHT_WINDOW_GROUND = "#ffffff";
const DARK_WINDOW_GROUND = "#0a0a0a";
const ERROR_PAGE_PALETTE = Object.freeze({
  light: Object.freeze({
    ground: LIGHT_WINDOW_GROUND,
    ink: "#0a0a0a",
    muted: "#525252",
    line: "#e8e8e8",
    focus: "#0877e5",
  }),
  dark: Object.freeze({
    ground: DARK_WINDOW_GROUND,
    ink: "#f5f5f5",
    muted: "#a3a3a3",
    line: "#2a2a2a",
    focus: "#65afff",
  }),
});
const MAX_EXTERNAL_LINK_LENGTH = 4096;
// biome-ignore lint/suspicious/noControlCharactersInRegex: ASCII control characters are the boundary this link rule rejects.
const EXTERNAL_LINK_CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/;
const DEFAULT_PICKER_WIDTH = 320;
const DEFAULT_PICKER_HEIGHT = 460;
const DEFAULT_PICKER_MARGIN = 12;
const DEFAULT_PICKER_GAP = 6;
const DEFAULT_SPACES_URL = "neha://ui/spaces.html";
const DEFAULT_LAUNCHER_URL = "neha://ui/desktop.html";

/**
 * The shared shell every domain module reads and writes: configuration, live
 * state, and the functions the modules call by name. The composition root
 * assembles it from this file and the module exports.
 * @typedef {import("./shell-context").ShellContext} ShellContext
 * @typedef {{ key: string, view: import("electron").WebContentsView | null, origin: string | null, url: string, waiting: number, online: boolean, lastUsed: number, handoffRoot?: string | null, loading?: boolean, rootRedirect?: string | null, pendingFragment?: string | null, consoleProbe?: Promise<void> | null, loadError?: { failedUrl: string }, direct?: import("./selection").DirectEntry }} SpaceEntry
 * @typedef {import("electron").WebContentsView} ViewLike
 * @typedef {{
 *   permission: unknown,
 *   pageKind: unknown,
 *   origin: string | null,
 *   mediaTypes?: unknown,
 *   allowedOrigins: ReadonlySet<string>,
 *   requester?: unknown,
 *   requestingUrl?: unknown,
 *   isMainFrame?: unknown,
 *   uiScheme?: string,
 * }} MediaRequestDecision
 * @typedef {{
 *   permission: unknown,
 *   pageKind: unknown,
 *   origin: string | null,
 *   mediaType?: unknown,
 *   allowedOrigins: ReadonlySet<string>,
 *   requester?: unknown,
 *   requestingUrl?: unknown,
 *   isMainFrame?: unknown,
 *   uiScheme?: string,
 * }} MediaCheckDecision
 * @typedef {{
 *   permission: unknown,
 *   pageKind: unknown,
 *   requester: unknown,
 *   requestingUrl?: unknown,
 *   isMainFrame?: unknown,
 *   origin: string | null,
 *   rootOrigin: string | null,
 *   allowedOrigins: ReadonlySet<string>,
 *   uiScheme: string,
 * }} ClipboardWriteDecision
 */

/**
 * Normalizes an origin or URL through the shell's saved-address rule.
 * Opaque origins (`"null"`) and unparseable values are never a Space origin.
 * @param {unknown} value
 * @param {(value: unknown) => string | null} originKey
 * @returns {string | null}
 */
function permissionOrigin(value, originKey) {
  if (typeof value !== "string" || value.trim() === "") return null;
  let origin;
  try {
    origin = originKey(value);
  } catch {
    return null;
  }
  if (typeof origin !== "string" || origin === "" || origin === "null") return null;
  return origin;
}

/**
 * The origin making a permission request. An explicit security origin wins:
 * when it is present it is authoritative, so an opaque sandboxed frame
 * (`securityOrigin: "null"`) cannot fall back to a URL that names a Space.
 * @param {unknown} details
 * @param {(value: unknown) => string | null} originKey
 * @returns {string | null}
 */
function permissionRequesterOrigin(details, originKey) {
  if (typeof details !== "object" || details === null) return null;
  const source =
    /** @type {{ securityOrigin?: unknown, requestingOrigin?: unknown, requestingUrl?: unknown }} */ (
      details
    );
  for (const candidate of [source.securityOrigin, source.requestingOrigin, source.requestingUrl]) {
    if (candidate === undefined || candidate === null) continue;
    if (typeof candidate !== "string" || candidate.trim() === "") return null;
    return permissionOrigin(candidate, originKey);
  }
  return null;
}

/**
 * The raw value naming the frame making a permission request, before it is
 * reduced to an origin. An explicit security origin wins for the same reason it
 * does in {@link permissionRequesterOrigin}.
 * @param {unknown} details
 * @returns {string | null}
 */
function permissionRequesterValue(details) {
  if (typeof details !== "object" || details === null) return null;
  const source =
    /** @type {{ securityOrigin?: unknown, requestingOrigin?: unknown, requestingUrl?: unknown }} */ (
      details
    );
  for (const candidate of [source.securityOrigin, source.requestingOrigin, source.requestingUrl]) {
    if (candidate === undefined || candidate === null) continue;
    if (typeof candidate !== "string" || candidate.trim() === "") return null;
    return candidate;
  }
  return null;
}

/**
 * Whether a value names one of the shell's own pages. The shell serves those
 * from its privileged scheme on the `ui` host, and a non-standard scheme has no
 * serializable origin, so the scheme and host are matched directly.
 * @param {unknown} value
 * @param {string} uiScheme
 * @returns {boolean}
 */
function isShellPage(value, uiScheme) {
  if (typeof value !== "string" || uiScheme === "") return false;
  try {
    const parsed = new URL(value);
    return parsed.protocol === `${uiScheme}:` && parsed.hostname === "ui";
  } catch {
    return false;
  }
}

/**
 * Whether a URL points strictly to the bundled Quick Ask companion bar document
 * (`<uiScheme>://ui/companion-bar.html`). Rejects orb, picker, and every other
 * shell or external URL.
 * @param {unknown} value
 * @param {string | undefined} uiScheme
 * @returns {boolean}
 */
function isCompanionBarUrl(value, uiScheme) {
  if (typeof value !== "string" || typeof uiScheme !== "string" || uiScheme === "") return false;
  try {
    const parsed = new URL(value);
    return (
      parsed.protocol === `${uiScheme}:` &&
      parsed.hostname === "ui" &&
      parsed.pathname === "/companion-bar.html"
    );
  } catch {
    return false;
  }
}

/**
 * Dual-check for `companion-bar` permissions: the authoritative requester must
 * belong to the shell's own privileged scheme/host (rejecting opaque `"null"`
 * sandboxed frames), the concrete requesting URL must name `companion-bar.html`,
 * and subframes are rejected.
 * @param {{ requester?: unknown, requestingUrl?: unknown, isMainFrame?: unknown, uiScheme?: string }} input
 * @returns {boolean}
 */
function isTrustedCompanionBarRequest({ requester, requestingUrl, isMainFrame, uiScheme }) {
  if (isMainFrame === false) return false;
  return (
    typeof uiScheme === "string" &&
    uiScheme !== "" &&
    isShellPage(requester, uiScheme) &&
    isCompanionBarUrl(requestingUrl, uiScheme)
  );
}

/**
 * Whether a media permission request asks for audio capture only. Electron's
 * `getUserMedia({ audio: true })` reports `["audio"]`; a missing, empty,
 * camera-only, or mixed list is refused.
 * @param {unknown} mediaTypes
 * @returns {boolean}
 */
function audioOnlyMediaTypes(mediaTypes) {
  return (
    Array.isArray(mediaTypes) &&
    mediaTypes.length > 0 &&
    mediaTypes.every((type) => type === "audio")
  );
}

/**
 * Whether a `media` permission request may be granted. Only a Space page
 * whose requesting origin belongs to a saved or live Space, and whose media
 * types are audio alone, qualifies; every other permission and page is
 * denied.
 * @param {MediaRequestDecision} input
 * @returns {boolean}
 */
function mediaRequestAllowed({
  permission,
  pageKind,
  origin,
  mediaTypes,
  allowedOrigins,
  requester,
  requestingUrl,
  isMainFrame,
  uiScheme,
}) {
  if (permission !== "media" || !audioOnlyMediaTypes(mediaTypes)) return false;
  if (pageKind === "companion-bar") {
    return isTrustedCompanionBarRequest({ requester, requestingUrl, isMainFrame, uiScheme });
  }
  return (
    pageKind === "space" &&
    typeof origin === "string" &&
    origin !== "null" &&
    allowedOrigins.has(origin)
  );
}

/**
 * Whether a `media` permission check may be granted to a Space or Quick Ask bar
 * page. Electron 45 passes the pending access in `details.mediaType` (`"audio"`,
 * `"video"`, or `"unknown"`), not the request's `mediaTypes` array. The check
 * admits only `"audio"` and fails closed on a missing or unknown media type, so
 * a video-only check cannot pass on its own; the request handler independently
 * enforces the audio-only `mediaTypes` list for every capture request.
 * @param {MediaCheckDecision} input
 * @returns {boolean}
 */
function mediaCheckAllowed({
  permission,
  pageKind,
  origin,
  mediaType,
  allowedOrigins,
  requester,
  requestingUrl,
  isMainFrame,
  uiScheme,
}) {
  if (permission !== "media" || mediaType !== "audio") return false;
  if (pageKind === "companion-bar") {
    return isTrustedCompanionBarRequest({ requester, requestingUrl, isMainFrame, uiScheme });
  }
  return (
    pageKind === "space" &&
    typeof origin === "string" &&
    origin !== "null" &&
    allowedOrigins.has(origin)
  );
}

/**
 * Whether a page may write the clipboard. Every copy control writes text that
 * the page already shows; nothing here reads what the user copied elsewhere,
 * and every other permission stays denied. Three page kinds qualify, each by
 * its own address: a Space page whose origin the shell saved or is showing, the
 * deployment Console at the root the shell opened, and the shell's own trusted
 * page, which is matched by scheme and host so a cross-origin frame inside it
 * cannot borrow the grant.
 *
 * The requester is resolved from whichever of `securityOrigin`,
 * `requestingOrigin`, or `requestingUrl` the Electron version supplies. In
 * Electron 45 a request carries only `requestingUrl`, so a sandboxed frame is
 * matched by its address rather than refused as opaque; the browser's
 * Permissions Policy still withholds the async clipboard from an opaque frame
 * unless the host granted it through `allow="clipboard-write"`, and this grant
 * never extends to reading.
 * @param {ClipboardWriteDecision} input
 * @returns {boolean}
 */
function clipboardWriteAllowed({
  permission,
  pageKind,
  requester,
  requestingUrl,
  isMainFrame,
  origin,
  rootOrigin,
  allowedOrigins,
  uiScheme,
}) {
  if (permission !== "clipboard-sanitized-write") return false;
  if (pageKind === "trusted") return isShellPage(requester, uiScheme);
  if (pageKind === "companion-bar") {
    return isTrustedCompanionBarRequest({ requester, requestingUrl, isMainFrame, uiScheme });
  }
  if (typeof origin !== "string" || origin === "null") return false;
  if (pageKind === "space") return allowedOrigins.has(origin);
  if (pageKind === "root") return typeof rootOrigin === "string" && origin === rootOrigin;
  return false;
}

/**
 * @param {unknown} value
 */
function escapeHtml(value) {
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

// A failed load must leave a readable surface rather than a blank window. The
// page carries only calm, localized copy and no URL or protocol diagnostic.
/**
 * @param {{ loadFailedTitle: string, loadFailedMessage: string }} copy
 * @param {boolean} dark
 * @param {unknown} [locale]
 */
function loadErrorPage(copy, dark, locale = "en-US") {
  const lang = locale === "zh-CN" ? "zh-CN" : "en-US";
  const title = escapeHtml(copy.loadFailedTitle);
  const message = escapeHtml(copy.loadFailedMessage);
  // Match BrowserWindow's dark/light surface (`#0a0a0a` / `#ffffff`) and the
  // core palette roles in tokens.css so there is no seam between window and error page.
  const initial = dark ? ERROR_PAGE_PALETTE.dark : ERROR_PAGE_PALETTE.light;
  const lightTokens = ERROR_PAGE_PALETTE.light;
  const darkTokens = ERROR_PAGE_PALETTE.dark;
  return `<!doctype html>
<html lang="${lang}">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title}</title>
  <style>
    :root {
      color-scheme: ${dark ? "dark" : "light"};
      --err-ground: ${initial.ground};
      --err-ink: ${initial.ink};
      --err-muted: ${initial.muted};
      --err-line: ${initial.line};
      --err-focus: ${initial.focus};
    }
    @media (prefers-color-scheme: light) {
      :root {
        color-scheme: light;
        --err-ground: ${lightTokens.ground};
        --err-ink: ${lightTokens.ink};
        --err-muted: ${lightTokens.muted};
        --err-line: ${lightTokens.line};
        --err-focus: ${lightTokens.focus};
      }
    }
    @media (prefers-color-scheme: dark) {
      :root {
        color-scheme: dark;
        --err-ground: ${darkTokens.ground};
        --err-ink: ${darkTokens.ink};
        --err-muted: ${darkTokens.muted};
        --err-line: ${darkTokens.line};
        --err-focus: ${darkTokens.focus};
      }
    }
    html, body { height: 100%; margin: 0; }
    body {
      display: grid;
      place-items: center;
      padding: 24px;
      background: var(--err-ground);
      color: var(--err-ink);
      font-family: "Inter", "PingFang SC", "Microsoft YaHei", system-ui, sans-serif;
      line-height: 1.5;
    }
    main { max-width: 420px; }
    h1 { margin: 0 0 8px; font-size: 17px; font-weight: 600; letter-spacing: -0.015em; }
    p { margin: 0; color: var(--err-muted); font-size: 14px; }
    :focus-visible { outline: 2px solid var(--err-focus); outline-offset: 2px; }
    html[lang="zh-CN"] body { line-height: 1.6; }
    html[lang="zh-CN"] h1 { letter-spacing: 0; }
  </style>
  </head>
  <body>
  <main role="alert">
    <h1>${title}</h1>
    <p>${message}</p>
  </main>
  </body>
  </html>`;
}

/** @param {string} hostname */
function isLoopbackHostname(hostname) {
  if (hostname === "localhost" || hostname === "127.0.0.1" || hostname === "[::1]") {
    return true;
  }
  return (
    hostname.endsWith(".localhost") &&
    hostname.length > ".localhost".length &&
    !hostname.startsWith(".") &&
    !hostname.includes("..")
  );
}

/**
 * @param {URL} url
 * @param {string} raw
 */
function isAllowedMailto(url, raw) {
  if (/%0a|%0d|%00/i.test(raw)) return false;
  if (url.hostname !== "" || url.port !== "") return false;
  const pathname = url.pathname;
  if (pathname.startsWith("/") || pathname.startsWith("\\")) return false;
  if (pathname === "") return url.search.length > 1;
  let decodedPath;
  try {
    decodedPath = decodeURIComponent(pathname);
  } catch {
    return false;
  }
  const recipients = decodedPath.split(",");
  for (const recipient of recipients) {
    if (
      recipient === "" ||
      recipient.startsWith("-") ||
      recipient.startsWith("/") ||
      recipient.startsWith("\\") ||
      /\s/.test(recipient) ||
      EXTERNAL_LINK_CONTROL_CHARACTERS.test(recipient)
    ) {
      return false;
    }
  }
  if (url.search.length > 1) return true;
  return recipients.every((recipient) => recipient.includes("@"));
}

/**
 * Whether a window-open request is an external link the shell may hand to
 * the operating system: HTTPS, a loopback HTTP address, or a safe mailto.
 * @param {unknown} value
 */
function isAllowedExternalLink(value) {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > MAX_EXTERNAL_LINK_LENGTH ||
    EXTERNAL_LINK_CONTROL_CHARACTERS.test(value)
  ) {
    return false;
  }
  let url;
  try {
    url = new URL(value);
  } catch {
    return false;
  }
  if (url.protocol === "mailto:") {
    if (url.username !== "" || url.password !== "") return false;
    return isAllowedMailto(url, value);
  }
  if (url.username !== "" || url.password !== "") return false;
  if (url.protocol === "https:") return url.hostname !== "";
  if (url.protocol === "http:") return isLoopbackHostname(url.hostname);
  return false;
}

/**
 * Whether `value` points back into this view's own Space or deployment root
 * origin (including a Local Space's loopback-to-canonical redirect).
 * @param {string | null} spaceOrigin
 * @param {string | null} rootOrigin
 * @param {string} value
 * @param {{ canonicalLocalRedirect: typeof defaultSelection.canonicalLocalRedirect }} [selection]
 */
function isInternalViewLink(spaceOrigin, rootOrigin, value, selection = defaultSelection) {
  let target;
  try {
    target = new URL(value);
  } catch {
    return false;
  }
  if (target.origin === "" || target.origin === "null") return false;
  if (spaceOrigin !== null) {
    if (
      target.origin === spaceOrigin ||
      selection.canonicalLocalRedirect(spaceOrigin, target.href) ||
      selection.canonicalLocalRedirect(target.origin, spaceOrigin)
    ) {
      return true;
    }
  }
  return rootOrigin !== null && target.origin === rootOrigin;
}

/**
 * Clamps the floating Spaces picker panel inside a window of `(width, height)`.
 * @param {number} width
 * @param {number} height
 * @param {{
 *   anchor?: { x: number, y: number, height?: number } | null,
 *   pickerWidth?: number,
 *   pickerHeight?: number,
 *   margin?: number,
 *   gap?: number,
 * }} [options]
 */
function pickerBounds(
  width,
  height,
  {
    anchor = null,
    pickerWidth = DEFAULT_PICKER_WIDTH,
    pickerHeight = DEFAULT_PICKER_HEIGHT,
    margin = DEFAULT_PICKER_MARGIN,
    gap = DEFAULT_PICKER_GAP,
  } = {},
) {
  const panelWidth = Math.min(pickerWidth, Math.max(240, width - margin * 2));
  const panelX = anchor ? anchor.x - 4 : Math.round((width - panelWidth) / 2);
  const panelY = anchor ? anchor.y + (anchor.height ?? 0) + gap : 56;
  const x = Math.max(margin, Math.min(panelX, Math.max(margin, width - panelWidth - margin)));
  const y = Math.max(margin, Math.min(panelY, Math.max(margin, height - 220)));
  const maxHeight = Math.min(pickerHeight, Math.max(180, height - y - margin));
  return { x, y, width: panelWidth, height: maxHeight };
}

/**
 * Builds the trusted Spaces picker URL with clamped bounds and allowlisted locale.
 * @param {{ x: number, y: number, width: number, height: number } | null | undefined} bounds
 * @param {unknown} locale
 * @param {string} [baseUrl]
 */
function pickerPageUrl(bounds, locale, baseUrl = DEFAULT_SPACES_URL) {
  const url = new URL(baseUrl);
  if (bounds) {
    url.searchParams.set("x", String(bounds.x));
    url.searchParams.set("y", String(bounds.y));
    url.searchParams.set("w", String(bounds.width));
    url.searchParams.set("h", String(bounds.height));
  }
  const safeLocale = validLocale(locale);
  if (safeLocale !== null) {
    url.searchParams.set("locale", safeLocale);
  }
  return url.toString();
}

/**
 * Builds the trusted launcher URL, optionally targeting Remote Access settings.
 * @param {boolean} [remoteAccess]
 * @param {string | null} [returnKey]
 * @param {{ baseUrl?: string, locale?: unknown, fallbackLocale?: unknown, recovery?: boolean }} [options]
 */
function launcherPageUrl(
  remoteAccess = false,
  returnKey = null,
  { baseUrl = DEFAULT_LAUNCHER_URL, locale = null, fallbackLocale = null, recovery = false } = {},
) {
  const url = new URL(baseUrl);
  if (recovery) url.searchParams.set("recovery", "1");
  if (remoteAccess) url.searchParams.set("remote-access", "1");
  if (remoteAccess && returnKey) url.searchParams.set("return", returnKey);
  const savedLocale = validLocale(locale) ?? validLocale(fallbackLocale);
  if (savedLocale !== null) url.searchParams.set("locale", savedLocale);
  return url.toString();
}

/**
 * The URL a Space view's first load uses, carrying at most one startup
 * fragment.
 *
 * A fresh Local Space opens `/setup` with a one-time bootstrap token in its
 * own fragment; replacing that fragment with `#connect-phone` would lose the
 * token, so setup comes first. The fragment otherwise rides the first
 * navigation, where the client reads it at mount, rather than a second
 * same-document navigation Chromium may not treat as a load.
 * @param {string} url
 * @param {unknown} fragment
 */
function initialLoadUrl(url, fragment) {
  if (typeof fragment !== "string" || fragment === "") return url;
  let target;
  try {
    target = new URL(String(url));
  } catch {
    return url;
  }
  if (target.pathname === "/setup" || target.hash !== "") return url;
  target.hash = fragment;
  return target.href;
}

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createWindows({ ctx, electron, lib }) {
  const {
    BrowserWindow,
    Menu,
    Notification,
    WebContentsView,
    app,
    nativeTheme,
    session,
    shell,
    systemPreferences,
  } = electron;
  const { URL, hidesOnClose, logs, parseSpaceTitle, path, process, selection } = lib;

  const ERROR_PAGE_URL = "data:text/html;charset=utf-8,";
  /** @type {WeakMap<object, string>} */
  const viewPageKinds = new WeakMap();
  /** Space views whose background throttling this shell relaxed for a call. */
  const voiceUnthrottledViews = new WeakMap();
  // Tests may inject a clipboard through the Electron subset; the real shell
  // resolves Electron's clipboard lazily when a context menu copies a link.
  /** @type {import("electron").Clipboard | null} */
  const injectedClipboard = /** @type {any} */ (electron).clipboard ?? null;
  /** @type {import("electron").Clipboard | null} */
  let loadedClipboard = null;

  /** @param {unknown} error */
  function errorText(error) {
    return /** @type {{ message?: string }} */ (error)?.message || String(error);
  }

  /**
   * The trusted error page's address. Only the view name and the active
   * language travel; the failed address and protocol diagnostics stay in the
   * main process.
   */
  function errorPageUrl() {
    const url = new URL(ctx.LAUNCHER_URL);
    url.searchParams.set("load-error", "1");
    const locale = validLocale(ctx.effectiveLocale());
    if (locale !== null) url.searchParams.set("locale", locale);
    return url.toString();
  }

  /**
   * @param {any} contents
   * @param {unknown} failedUrl
   */
  function showStaticLoadError(contents, failedUrl) {
    if (!contents || contents.isDestroyed?.()) return;
    // The fallback page itself must never trigger another fallback.
    if (String(failedUrl).startsWith("data:")) return;
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    const html = loadErrorPage(
      copy,
      nativeTheme?.shouldUseDarkColors === true,
      ctx.effectiveLocale(),
    );
    try {
      void Promise.resolve(contents.loadURL(`${ERROR_PAGE_URL}${encodeURIComponent(html)}`)).catch(
        () => {},
      );
    } catch {}
  }

  /**
   * Shows the trusted error page for the active Space or deployment root. The
   * failed view stays alive underneath, keeping its session and cookies, and
   * only the trusted `neha://ui` view carries the two exits.
   * @param {{ kind: "space", key: string } | { kind: "root" }} target
   */
  function showTrustedLoadError(target) {
    if (!ctx.mainWindow || ctx.mainWindow.isDestroyed?.()) return false;
    if (typeof ctx.LAUNCHER_URL !== "string" || typeof ctx.createView !== "function") return false;
    const pageUrl = errorPageUrl();
    let errorView = ctx.errorView && ctx.liveView(ctx.errorView) ? ctx.errorView : null;
    if (!errorView) {
      try {
        errorView = ctx.createView(pageUrl, null, "trusted");
      } catch {
        return false;
      }
      if (!errorView?.webContents) return false;
      ctx.errorView = errorView;
      errorView.webContents.on?.("destroyed", () => {
        if (ctx.errorView === errorView) {
          ctx.errorView = undefined;
          ctx.errorTarget = null;
        }
      });
    }
    ctx.errorTarget = target;
    ctx.attach(errorView);
    ctx.applyWindowTitle?.();
    ctx.installMenu?.();
    try {
      void Promise.resolve(errorView.webContents.loadURL(pageUrl)).catch(() => {});
    } catch {
      showStaticLoadError(errorView.webContents, pageUrl);
    }
    return true;
  }

  /** Detaches the trusted error state; the next attach removes its view. */
  function clearLoadError() {
    ctx.errorTarget = null;
    ctx.rootLoadError = null;
  }

  /**
   * Clears a matching trusted error state after its target commits a page, and
   * puts the real view back when the error page was covering it.
   * @param {{ kind: "space", key: string } | { kind: "root" }} target
   */
  function clearLoadErrorFor(target) {
    const current = ctx.errorTarget;
    if (!current || current.kind !== target.kind) return;
    if (target.kind === "space" && (current.kind !== "space" || current.key !== target.key)) {
      return;
    }
    ctx.errorTarget = null;
    if (target.kind === "root") ctx.rootLoadError = null;
    if (!ctx.mainWindow) return;
    const active = activeView();
    if (active && active !== ctx.errorView && ctx.liveView(active)) ctx.attach(active);
  }

  /**
   * Whether a Space's failure already left a readable error on screen.
   * @param {SpaceEntry} entry
   */
  function loadErrorShowingFor(entry) {
    if (ctx.errorTarget?.kind === "space" && ctx.errorTarget.key === entry.key) return true;
    return entry.loadError !== undefined && activeView() === entry.view;
  }

  /** Whether the deployment root's failure already left a readable error. */
  function rootLoadErrorShowing() {
    if (ctx.errorTarget?.kind === "root") return true;
    return ctx.rootLoadError != null && activeView() === ctx.rootView;
  }

  /**
   * Records a main-frame failure and replaces the window with the trusted
   * error page only when the failed view is the active one. A background Space
   * never steals the window; the next visit retries its load.
   * @param {ViewLike} view
   * @param {string} kind
   * @param {SpaceEntry | null} entry
   * @param {unknown} failedUrl
   */
  function handleLoadFailure(view, kind, entry, failedUrl) {
    const contents = view.webContents;
    if (!contents || contents.isDestroyed?.()) return;
    if (String(failedUrl).startsWith("data:")) return;
    if (kind === "trusted") {
      // The trusted page itself failed; no shell page can draw its exits.
      showStaticLoadError(contents, failedUrl);
      return;
    }
    if (kind === "root") {
      ctx.rootLoadError = { failedUrl: String(failedUrl) };
      if (activeView() !== view) return;
      if (!showTrustedLoadError({ kind: "root" })) showStaticLoadError(contents, failedUrl);
      return;
    }
    if (entry) {
      entry.loadError = { failedUrl: String(failedUrl) };
      if (activeView() !== view) return;
      if (!showTrustedLoadError({ kind: "space", key: entry.key })) {
        showStaticLoadError(contents, failedUrl);
      }
      return;
    }
    showStaticLoadError(contents, failedUrl);
  }

  /**
   * The page kind the shell created for one webContents, or null for a
   * contents the shell does not own.
   * @param {unknown} contents
   */
  function pageKindOf(contents) {
    if ((typeof contents !== "object" && typeof contents !== "function") || contents === null) {
      return null;
    }
    if (/** @type {{ isDestroyed?: () => boolean }} */ (contents).isDestroyed?.()) return null;
    const known = viewPageKinds.get(/** @type {object} */ (contents));
    if (known) return known;
    if (ctx.isCompanionBarPage?.(contents)) return "companion-bar";
    return null;
  }

  /**
   * Every origin a Space page may hold: saved remote Spaces, live Space views,
   * the active Space, and a SingleOrigin Hosted Space's shared root origin.
   * Origins come only from the shell's saved addresses and live entries, never
   * from the requesting page, so an outside origin can never match.
   */
  function spacePermissionOrigins() {
    /** @type {Set<string>} */
    const origins = new Set();
    /** @param {unknown} value */
    const add = (value) => {
      const origin = permissionOrigin(value, selection.originKey);
      if (origin !== null) origins.add(origin);
    };
    /** @param {unknown} key */
    const addSingleOriginRoot = (key) => {
      if (typeof key !== "string" || key === selection.LOCAL_KEY) return;
      if (typeof selection.singleOriginRootFor !== "function") return;
      add(selection.singleOriginRootFor(ctx.model, key));
    };
    for (const remote of ctx.model?.remotes ?? []) {
      const origin = permissionOrigin(remote?.url, selection.originKey);
      if (origin === null) continue;
      origins.add(origin);
      addSingleOriginRoot(origin);
    }
    for (const [key, entry] of ctx.spaces) {
      if (key !== selection.LOCAL_KEY) {
        const keyOrigin = permissionOrigin(key, selection.originKey);
        if (keyOrigin !== null) {
          origins.add(keyOrigin);
          addSingleOriginRoot(key);
        }
      }
      add(entry?.origin);
      add(entry?.url);
    }
    if (typeof ctx.activeKey === "string" && ctx.activeKey !== ctx.LAUNCHER_KEY) {
      if (ctx.activeKey !== selection.LOCAL_KEY) {
        const active = permissionOrigin(ctx.activeKey, selection.originKey);
        if (active !== null) {
          origins.add(active);
          addSingleOriginRoot(ctx.activeKey);
        }
      }
    }
    add(ctx.localOrigin);
    return origins;
  }

  /**
   * Grants an already-authorized audio request. On macOS, microphone capture
   * also needs the operating system's consent, so the handler awaits
   * `systemPreferences.askForMediaAccess("microphone")` and calls the Electron
   * callback exactly once with its answer. Other platforms never ask. A
   * missing or rejected request fails closed.
   * @param {(allowed: boolean) => void} callback
   */
  function grantMediaRequest(callback) {
    let answered = false;
    /** @param {unknown} allowed */
    const answer = (allowed) => {
      if (answered) return;
      answered = true;
      callback(allowed === true);
    };
    if (process.platform !== "darwin") {
      answer(true);
      return;
    }
    if (!systemPreferences || typeof systemPreferences.askForMediaAccess !== "function") {
      ctx.log("macOS microphone access could not be requested");
      answer(false);
      return;
    }
    try {
      Promise.resolve(systemPreferences.askForMediaAccess("microphone")).then(
        (granted) => answer(granted === true),
        (error) => {
          ctx.log(
            "macOS microphone access could not be requested:",
            /** @type {{ message?: string }} */ (error)?.message || String(error),
          );
          answer(false);
        },
      );
    } catch (error) {
      ctx.log(
        "macOS microphone access could not be requested:",
        /** @type {{ message?: string }} */ (error)?.message || String(error),
      );
      answer(false);
    }
  }

  /**
   * Installs the shell's permission policy on one session: microphone capture
   * for a Space page, and a clipboard write for a page that already shows the
   * text. Every other permission, and every other page, is denied.
   *
   * Ordinary Spaces share the default session; a direct Space uses its own
   * persistent partition, so that partition receives the same handlers when
   * its view is first created. Assigning the pair replaces previous handlers,
   * so calling this again never stacks listeners or side effects.
   * @param {import("electron").Session} target
   */
  function installPermissionHandlersFor(target) {
    target.setPermissionRequestHandler(
      (
        /** @type {import("electron").WebContents} */ contents,
        /** @type {any} */ permission,
        /** @type {(allowed: boolean) => void} */ callback,
        /** @type {any} */ details,
      ) => {
        const pageKind = pageKindOf(contents);
        if (permission === "clipboard-sanitized-write") {
          let writable = false;
          try {
            writable = clipboardWriteAllowed({
              permission,
              pageKind,
              requester: permissionRequesterValue(details),
              requestingUrl: details?.requestingUrl,
              isMainFrame: details?.isMainFrame,
              origin: permissionRequesterOrigin(details, selection.originKey),
              rootOrigin: permissionOrigin(ctx.rootOrigin, selection.originKey),
              allowedOrigins: spacePermissionOrigins(),
              uiScheme: ctx.UI_SCHEME,
            });
          } catch {
            writable = false;
          }
          callback(writable);
          return;
        }
        let allowed = false;
        try {
          allowed = mediaRequestAllowed({
            permission,
            pageKind,
            origin: permissionRequesterOrigin(details, selection.originKey),
            mediaTypes: details?.mediaTypes,
            allowedOrigins: spacePermissionOrigins(),
            requester: permissionRequesterValue(details),
            requestingUrl: details?.requestingUrl,
            isMainFrame: details?.isMainFrame,
            uiScheme: ctx.UI_SCHEME,
          });
        } catch {
          allowed = false;
        }
        if (!allowed) {
          callback(false);
          return;
        }
        grantMediaRequest(callback);
      },
    );
    target.setPermissionCheckHandler(
      (
        /** @type {import("electron").WebContents | null} */ contents,
        /** @type {any} */ permission,
        /** @type {string} */ requestingOrigin,
        /** @type {any} */ details,
      ) => {
        try {
          const source = typeof details === "object" && details !== null ? details : {};
          const pageKind = pageKindOf(contents);
          const checkUrl =
            typeof source.requestingUrl === "string" && source.requestingUrl !== ""
              ? source.requestingUrl
              : typeof contents?.getURL === "function"
                ? contents.getURL()
                : undefined;
          if (permission === "clipboard-sanitized-write") {
            return clipboardWriteAllowed({
              permission,
              pageKind,
              requester: permissionRequesterValue({ ...source, requestingOrigin }),
              requestingUrl: checkUrl,
              isMainFrame: source.isMainFrame,
              origin: permissionRequesterOrigin(
                { ...source, requestingOrigin },
                selection.originKey,
              ),
              rootOrigin: permissionOrigin(ctx.rootOrigin, selection.originKey),
              allowedOrigins: spacePermissionOrigins(),
              uiScheme: ctx.UI_SCHEME,
            });
          }
          return mediaCheckAllowed({
            permission,
            pageKind,
            origin: permissionRequesterOrigin({ ...source, requestingOrigin }, selection.originKey),
            mediaType: /** @type {{ mediaType?: unknown }} */ (source).mediaType,
            allowedOrigins: spacePermissionOrigins(),
            requester: permissionRequesterValue({ ...source, requestingOrigin }),
            requestingUrl: checkUrl,
            isMainFrame: source.isMainFrame,
            uiScheme: ctx.UI_SCHEME,
          });
        } catch {
          return false;
        }
      },
    );
  }

  /** @type {WeakSet<object>} */
  const disabledServiceWorkerSessions = new WeakSet();

  /**
   * Keeps Service Workers from caching stale Space shells inside the desktop
   * app. Desktop already provides OS notifications, native load-error views,
   * and standard HTTP immutable asset caching; blocking `/sw.js` and clearing
   * only `serviceworkers` + `cachestorage` prevents even older remote Spaces
   * from locking a view onto a stale build without touching cookies or data.
   * @param {import("electron").Session | null | undefined} target
   */
  function disableServiceWorkersForSession(target) {
    if (!target || typeof target !== "object") return;
    if (disabledServiceWorkerSessions.has(target)) return;
    disabledServiceWorkerSessions.add(target);
    if (typeof target.clearStorageData === "function") {
      void Promise.resolve(
        target.clearStorageData({ storages: ["serviceworkers", "cachestorage"] }),
      ).catch(() => {});
    }
    if (typeof target.webRequest?.onBeforeRequest === "function") {
      target.webRequest.onBeforeRequest(
        {
          urls: ["http://*/sw.js", "http://*/sw.js?*", "https://*/sw.js", "https://*/sw.js?*"],
        },
        (details, cb) => {
          let cancel = false;
          try {
            cancel = new URL(details.url).pathname === "/sw.js";
          } catch {
            cancel = false;
          }
          cb({ cancel });
        },
      );
    }
  }

  function installPermissionHandlers() {
    installPermissionHandlersFor(session.defaultSession);
    disableServiceWorkersForSession(session.defaultSession);
  }

  /**
   * Tells every live Space page that the shell hid the window to its tray or
   * Dock, so an active dictation can cancel and release the microphone. A
   * tray hide does not reliably emit `visibilitychange` in every Space page;
   * the main process dispatches a plain DOM event into each Space view. A
   * closed page is skipped and a failed dispatch is ignored.
   */
  /** @param {ViewLike | null | undefined} view */
  function notifySpaceViewHidden(view) {
    const contents = view?.webContents;
    if (!contents || contents.isDestroyed?.()) return;
    if (typeof contents.executeJavaScript !== "function") return;
    try {
      void Promise.resolve(contents.executeJavaScript(WINDOW_HIDDEN_SCRIPT)).catch(() => {});
    } catch {}
  }

  function notifyWindowHidden() {
    for (const entry of ctx.spaces?.values?.() ?? []) {
      notifySpaceViewHidden(entry?.view);
    }
  }

  /**
   * Tells every Space view except `kept` that it left the window, so switching
   * Space, launcher, or root while recording cancels the take.
   */
  /** @param {ViewLike | null | undefined} kept */
  function notifyDetachedSpaceViews(kept) {
    for (const entry of ctx.spaces?.values?.() ?? []) {
      if (entry?.view && entry.view !== kept) notifySpaceViewHidden(entry.view);
    }
  }

  function createWindow() {
    ctx.mainWindow = new BrowserWindow({
      width: 1200,
      height: 800,
      minWidth: 720,
      minHeight: 520,
      // Paint the window in the palette the OS currently asks for, so the
      // first frame before any view attaches does not flash white in dark mode.
      backgroundColor: nativeTheme?.shouldUseDarkColors ? DARK_WINDOW_GROUND : LIGHT_WINDOW_GROUND,
      // The window paints its own ground until the first view is attached; a
      // window that waited for a page's first paint would never show one.
      show: true,
      title: ctx.appIdentity?.productName ?? "Neha",
      icon: app.isPackaged
        ? path.join(process.resourcesPath, "icon.png")
        : path.join(
            ctx.REPO_ROOT,
            "apps",
            "desktop",
            ctx.appIdentity?.iconDir ?? "build",
            "icon.png",
          ),
      autoHideMenuBar: true,
      webPreferences: {
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        preload: path.join(__dirname, "preload.js"),
      },
    });
    const window = ctx.mainWindow;
    ctx.installMenu();

    let themeListenerInstalled = false;
    const onThemeUpdated = () => {
      if (window.isDestroyed?.() || typeof window.setBackgroundColor !== "function") return;
      window.setBackgroundColor(
        nativeTheme?.shouldUseDarkColors ? DARK_WINDOW_GROUND : LIGHT_WINDOW_GROUND,
      );
    };
    if (typeof nativeTheme?.on === "function") {
      nativeTheme.on("updated", onThemeUpdated);
      themeListenerInstalled = true;
    }

    // The operating-system language may have changed while the app was in the
    // background. A window is recreated when it was closed, so its focus handler
    // is registered here rather than once for the process.
    window.on("focus", () => ctx.refreshSystemLocale?.());
    window.on("show", () => ctx.spaceMonitor?.setForeground(true));
    window.on("restore", () => ctx.spaceMonitor?.setForeground(true));
    window.on("hide", () => ctx.spaceMonitor?.setForeground(false));
    window.on("minimize", () => ctx.spaceMonitor?.setForeground(false));
    window.on("resize", () => ctx.layout());
    // macOS Hide (Cmd+H) and app-level hides reach the window here rather than
    // through the close path, so dictation still stops and releases the mic.
    window.on("hide", notifyWindowHidden);
    window.on("close", (/** @type {{ preventDefault(): void }} */ event) => {
      if (
        hidesOnClose({
          platform: process.platform,
          quitting: ctx.quitting,
          quitOnClose: ctx.model.quitOnClose,
          capture: Boolean(process.env.NEHA_DESKTOP_CAPTURE),
        })
      ) {
        event.preventDefault();
        window.hide();
        notifyWindowHidden();
        showKeepRunningNotice();
      }
    });
    window.on("closed", () => {
      if (themeListenerInstalled && typeof nativeTheme?.removeListener === "function") {
        nativeTheme.removeListener("updated", onThemeUpdated);
        themeListenerInstalled = false;
      }
      ctx.mainWindow = null;
    });
    installPermissionHandlers();
  }

  /**
   * Explains once, the first time closing the window keeps Neha running.
   *
   * The marker lives in the saved model, so a relaunch does not repeat the
   * notice; it is written before the notice is shown, so a failed save never
   * turns into a notice on every close. A platform without notification support
   * shows nothing and leaves the marker untouched.
   */
  function showKeepRunningNotice() {
    if (typeof Notification !== "function") return;
    if (typeof Notification.isSupported === "function" && !Notification.isSupported()) return;
    if (ctx.model?.keepRunningNoticeSeen === true) return;
    if (typeof ctx.markKeepRunningNoticeSeen !== "function") return;
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    let notice;
    try {
      notice = new Notification({
        title: copy.keepRunningNoticeTitle,
        body: copy.keepRunningNoticeBody,
      });
    } catch (error) {
      ctx.log?.(
        "could not show the keep-running notice:",
        /** @type {{ message?: string }} */ (error)?.message || String(error),
      );
      return;
    }
    // Only spend the one-time marker once the notice is ready to show.
    if (!ctx.markKeepRunningNoticeSeen()) return;
    notice.on?.("click", () => ctx.showMainWindow?.());
    notice.show();
  }

  /** Bring the shell back from the Dock, tray, or a second launch. */
  function showMainWindow() {
    if (ctx.quitting) return;
    if (!ctx.mainWindow || ctx.mainWindow.isDestroyed()) {
      ctx.createWindow();
      const active = ctx.liveView(ctx.activeView());
      if (active) {
        ctx.attach(active);
        ctx.applyWindowTitle();
      } else if (ctx.liveView(ctx.launcherView)) {
        ctx.rootActive = false;
        ctx.activeKey = ctx.LAUNCHER_KEY;
        ctx.attach(ctx.launcherView);
        ctx.applyWindowTitle();
        ctx.installMenu();
      } else {
        ctx.showLauncher();
      }
    } else {
      if (ctx.mainWindow.isMinimized()) ctx.mainWindow.restore();
      ctx.mainWindow.show();
      ctx.mainWindow.focus();
    }
    if (process.platform === "darwin" && typeof app.focus === "function") {
      app.focus({ steal: true });
    }
  }

  /** The URL path a navigation names, or null when the value is no URL.
   * @param {unknown} value
   */
  function pathnameOf(value) {
    try {
      return new URL(String(value)).pathname;
    } catch {
      return null;
    }
  }

  /**
   * Probes whether `origin` serves a Hosted SingleOrigin deployment.
   *
   * The deployment config names both the address mode and the deployment mode;
   * when that endpoint is unavailable, a validated `/api/space/bootstrap` that
   * claims single-origin is the same proof the Space's own load uses. Anything
   * else stays unproven so the caller fails closed. A Local deployment is never
   * a Hosted SingleOrigin, even when its bootstrap claims single-origin; only an
   * older bootstrap without a deployment mode keeps the previous Hosted proof.
   * @param {string} origin
   */
  async function probeHostedSingleOrigin(origin) {
    let config = null;
    try {
      config = typeof ctx.fetchHostConfig === "function" ? await ctx.fetchHostConfig(origin) : null;
    } catch (error) {
      ctx.log(
        "the deployment config could not be read:",
        /** @type {{ message?: string }} */ (error).message,
      );
    }
    if (config !== null && typeof config === "object") {
      return config.address_mode === "single_origin" && config.deployment_mode !== "local";
    }
    try {
      const bootstrap =
        typeof ctx.fetchSpaceBootstrap === "function"
          ? await ctx.fetchSpaceBootstrap(origin)
          : null;
      return bootstrap?.addressMode === "single_origin" && bootstrap?.deploymentMode !== "local";
    } catch (error) {
      ctx.log(
        "the Space bootstrap could not be read:",
        /** @type {{ message?: string }} */ (error).message,
      );
      return false;
    }
  }

  /** A view that runs one page, with the shell's preload and no Node.
   * @param {string} url
   * @param {SpaceEntry | null} [entry]
   * @param {string} [kind]
   * @param {string | null} [knownRoot]
   */
  function createView(
    url,
    entry = null,
    kind = url.startsWith(ctx.UI_SCHEME) ? "trusted" : "space",
    knownRoot = null,
  ) {
    const additionalArguments =
      kind === "trusted"
        ? []
        : kind === "space" &&
            typeof selection.LOCAL_KEY === "string" &&
            entry?.key === selection.LOCAL_KEY
          ? ["--neha-space", "--neha-local-space"]
          : [`--neha-${kind}`];
    // A direct Space keeps its bridge capability and Host Session cookies in
    // its own persistent partition, so they never mix with defaultSession or
    // another Space's session.
    const viewSession =
      kind === "space" && entry?.direct && typeof ctx.directSessionFor === "function"
        ? ctx.directSessionFor(entry.direct)
        : null;
    if (viewSession && viewSession !== session.defaultSession) {
      installPermissionHandlersFor(viewSession);
      disableServiceWorkersForSession(viewSession);
    }
    const view = new WebContentsView({
      webPreferences: {
        session: viewSession ?? session.defaultSession,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        preload: path.join(__dirname, "preload.js"),
        additionalArguments,
        // Only a Space hosts a voice call. Starting one from the companion
        // Bar while the main window is hidden needs audio to start without a
        // gesture on the Space page; trusted, root, and foreign pages keep
        // Electron's default.
        ...(kind === "space" ? { autoplayPolicy: "no-user-gesture-required" } : {}),
      },
    });
    const contents = view.webContents;
    if (contents && typeof contents === "object") viewPageKinds.set(contents, kind);
    contents.setWindowOpenHandler((/** @type {{ url: string }} */ options) => {
      openExternalLink(options.url);
      return { action: "deny" };
    });
    // A Space page keeps its own origin, except the loopback-to-canonical
    // `*.localhost` redirect and the deployment root's one Space sign-in page.
    // The root page has its own view and may only return through one handoff.
    const spaceKey = kind === "space" ? selection.originKey(url) : null;
    const viewRoot = kind === "root" ? selection.normalizedRoot(url) : null;
    // Native editing, selection, image, and whitelisted-link actions. The view
    // kind keeps the same trust boundary as the preload bridge: trusted pages
    // never get image or external-link actions, and internal Space/root URLs
    // never get "Open in Browser".
    contents.on("context-menu", (_event, params) =>
      showContextMenu(contents, kind, params, {
        spaceOrigin: kind === "space" ? (entry?.origin ?? spaceKey) : null,
        rootOrigin: viewRoot,
      }),
    );
    const initialRoot =
      kind === "space" &&
      knownRoot !== null &&
      entry?.key !== selection.LOCAL_KEY &&
      (selection.isDirectSubdomainOf(url, knownRoot) ||
        (selection.savedRootFor(ctx.model, spaceKey) === selection.normalizedRoot(knownRoot) &&
          selection.isCustomSpaceOrigin(url, knownRoot)))
        ? selection.normalizedRoot(knownRoot)
        : null;
    const spaceRootForView = () => {
      if (kind !== "space" || entry?.key === selection.LOCAL_KEY) return null;
      const currentKey = entry?.key ?? spaceKey;
      return (
        (currentKey ? selection.savedRootFor(ctx.model, currentKey) : null) ??
        entry?.handoffRoot ??
        initialRoot
      );
    };
    /** @param {{ preventDefault(): void }} event @param {string} next @param {boolean} redirect */
    const guardNavigation = (event, next, redirect) => {
      if (viewRoot !== null) {
        const handoff = selection.rootHandoff(
          viewRoot,
          next,
          selection.customSpaceOriginsForRoot(ctx.model, viewRoot),
        );
        if (handoff) {
          event.preventDefault();
          void ctx
            .openRootHandoff(handoff, viewRoot)
            .catch((error) =>
              ctx.logLoadError("could not open the Space from Your Spaces", handoff.key, error),
            );
          return;
        }
        const customCandidate = selection.customHandoffCandidate(viewRoot, next);
        if (customCandidate && typeof ctx.fetchSpaceBootstrap === "function") {
          event.preventDefault();
          void ctx
            .fetchSpaceBootstrap(customCandidate.key)
            .then((bootstrap) => {
              if (
                bootstrap?.addressMode !== "subdomain" ||
                bootstrap?.customDomain !== true ||
                bootstrap?.rootOrigin !== viewRoot
              ) {
                return;
              }
              return ctx.openRootHandoff(
                { key: customCandidate.key, url: customCandidate.url, customDomain: true },
                viewRoot,
              );
            })
            .catch((error) =>
              ctx.logLoadError(
                "could not open the Space from Your Spaces",
                customCandidate.key,
                error,
              ),
            );
          return;
        }
        // A SingleOrigin Console shares its Space's origin, and that origin
        // serves every non-Console path from the Space page. Such a navigation
        // is an ordinary move back into the Space's own bridged view; the root
        // view never renders a Space page.
        const rootNextPath = pathnameOf(next);
        if (
          rootNextPath !== null &&
          selection.originKey(next) === viewRoot &&
          selection.rootNavigationAllowed(viewRoot, next) &&
          ctx.rootReturnKey !== null &&
          selection.singleOriginRootFor(ctx.model, ctx.rootReturnKey) === viewRoot &&
          !selection.isConsolePath(rootNextPath)
        ) {
          event.preventDefault();
          const key = ctx.rootReturnKey;
          void ctx
            .returnToRootSpaceAt(next)
            .catch((error) => ctx.logLoadError("could not return to the Space", key, error));
          return;
        }
      }
      const spaceRoot = spaceRootForView();
      const nextPath = pathnameOf(next);
      const nextOrigin = selection.originKey(next);
      // A Subdomain Hosted Space serves its Console and its sign-in, invitation,
      // and device entries from the deployment root. Such a navigation opens in
      // the bridge-less root view and keeps this Space as the return target.
      if (
        spaceKey !== null &&
        entry !== null &&
        spaceRoot !== null &&
        selection.isSpaceToRootTarget(spaceRoot, next)
      ) {
        event.preventDefault();
        if (entry.loading) {
          entry.rootRedirect = next;
        } else if (ctx.activeKey === entry.key) {
          const returnKey =
            selection.savedRootFor(ctx.model, entry.key) === spaceRoot ? entry.key : null;
          void ctx
            .openRoot(spaceRoot, next, returnKey)
            .catch((error) => ctx.logLoadError("could not open Your Spaces", spaceRoot, error));
        } else {
          ctx.log(`blocked a ${redirect ? "redirect" : "navigation"} to ${logs.redactUrl(next)}`);
        }
        return;
      }
      // A SingleOrigin Hosted Space serves its Console from the Space's own
      // origin, so this click would otherwise load console.html with the Space's
      // bridge. The root view is the only place the Console may render.
      const consoleRoot =
        entry === null || entry.key === selection.LOCAL_KEY
          ? null
          : selection.singleOriginRootFor(ctx.model, entry.key);
      if (
        entry !== null &&
        nextPath !== null &&
        consoleRoot !== null &&
        consoleRoot === spaceKey &&
        nextOrigin === consoleRoot &&
        selection.isConsolePath(nextPath)
      ) {
        event.preventDefault();
        // The first load's redirect is handed to `showSpace` after it settles,
        // the same way the deployment root's sign-in redirect is.
        if (entry.loading) {
          entry.rootRedirect = next;
        } else if (ctx.activeKey === entry.key) {
          void ctx
            .openRoot(consoleRoot, next, entry.key, { rememberRoot: false })
            .catch((error) => ctx.logLoadError("could not open the Console", consoleRoot, error));
        } else {
          ctx.log(`blocked a ${redirect ? "redirect" : "navigation"} to ${logs.redactUrl(next)}`);
        }
        return;
      }
      // A remote Space with no verified address metadata may still be a
      // SingleOrigin Hosted deployment whose Console shares its origin. That
      // Console must never load in the bridged view: probe once, open the
      // bridge-less root view only after the deployment proves Hosted
      // single-origin, and refuse the navigation otherwise.
      const savedRemote =
        spaceKey === null || entry === null || entry.key === selection.LOCAL_KEY
          ? null
          : ctx.model.remotes.find(
              (/** @type {{ url: string }} */ remote) =>
                selection.originKey(remote.url) === entry.key,
            );
      const addressMode = savedRemote?.addressMode;
      if (
        nextPath !== null &&
        spaceKey !== null &&
        entry !== null &&
        entry.key !== selection.LOCAL_KEY &&
        spaceRoot === null &&
        consoleRoot === null &&
        addressMode === undefined &&
        nextOrigin === spaceKey &&
        selection.isConsolePath(nextPath)
      ) {
        event.preventDefault();
        if (entry.consoleProbe === undefined) {
          const key = entry.key;
          const running = (async () => {
            try {
              const hosted = await probeHostedSingleOrigin(key);
              if (!hosted) {
                ctx.log(
                  `blocked a ${redirect ? "redirect" : "navigation"} to ${logs.redactUrl(next)}`,
                );
                return;
              }
              const stamped = selection.setRemoteBootstrap(ctx.model, key, {
                addressMode: "single_origin",
              });
              if (stamped !== ctx.model) ctx.writeModel(stamped);
              if (entry.loading) {
                entry.rootRedirect = next;
                return;
              }
              if (ctx.activeKey !== key) return;
              const root =
                selection.singleOriginRootFor(ctx.model, key) ?? selection.originKey(key);
              if (root === null) return;
              const returnKey = selection.rootReturnAllowed(ctx.model, root, key) ? key : null;
              await ctx.openRoot(root, next, returnKey, { rememberRoot: false });
            } catch (error) {
              ctx.logLoadError("could not open the Console", selection.originKey(key), error);
            }
          })();
          entry.consoleProbe = running;
          void running.finally(() => {
            if (entry.consoleProbe === running) delete entry.consoleProbe;
          });
        }
        return;
      }
      if (!ctx.navigationAllowed(spaceKey, next, viewRoot, spaceRoot)) {
        event.preventDefault();
        ctx.log(`blocked a ${redirect ? "redirect" : "navigation"} to ${logs.redactUrl(next)}`);
      }
    };
    contents.on(
      "will-navigate",
      (/** @type {{ preventDefault(): void }} */ event, /** @type {string} */ next) =>
        guardNavigation(event, next, false),
    );
    contents.on(
      "will-redirect",
      (/** @type {{ preventDefault(): void }} */ event, /** @type {string} */ next) =>
        guardNavigation(event, next, true),
    );
    if (entry) {
      // The page a Space shows is what the shell remembers: the invitation it
      // consumed, the canonical host a loopback address redirected to.
      const shown = (/** @type {any} */ _event, /** @type {unknown} */ next) =>
        ctx.notePage(entry, next);
      contents.on("did-navigate", (/** @type {any} */ event, /** @type {unknown} */ next) => {
        ctx.forgetCompanionSnapshot?.(entry.key);
        shown(event, next);
      });
      contents.on(
        "did-navigate-in-page",
        (
          /** @type {any} */ event,
          /** @type {unknown} */ next,
          /** @type {boolean} */ isMainFrame,
        ) => {
          if (isMainFrame) shown(event, next);
        },
      );
      const forgetIfOwned = () => {
        const current = ctx.spaces.get(entry.key);
        if (!current || current === entry) ctx.forgetCompanionSnapshot?.(entry.key);
      };
      contents.on("render-process-gone", forgetIfOwned);
      contents.on("destroyed", forgetIfOwned);
      contents.on(
        "did-fail-load",
        (
          /** @type {any} */ _event,
          /** @type {any} */ _code,
          /** @type {any} */ _text,
          /** @type {any} */ _url,
          /** @type {boolean} */ isMainFrame,
        ) => {
          if (isMainFrame) ctx.setOnline(entry, false);
        },
      );
    }
    if (kind === "root") {
      contents.on("did-navigate", (/** @type {any} */ _event, /** @type {unknown} */ next) =>
        noteRootPage(next),
      );
    }
    contents.on(
      "did-fail-load",
      (
        /** @type {any} */ _event,
        /** @type {number} */ code,
        /** @type {any} */ _text,
        /** @type {unknown} */ failedUrl,
        /** @type {boolean} */ isMainFrame,
      ) => {
        // An aborted same-document navigation is not a failed page, and a
        // subframe failure must not replace the page the reader is on.
        if (!isMainFrame || code === -3) return;
        if (entry) ctx.forgetCompanionSnapshot?.(entry.key);
        handleLoadFailure(view, kind, entry, failedUrl);
      },
    );
    return view;
  }

  /** Records the origin of the page a Space shows, and settles its saved address.
   * @param {SpaceEntry} entry
   * @param {unknown} url
   */
  function notePage(entry, url) {
    // The shell's own load-failure page has no origin in the Space list: it
    // neither settles the address nor marks the Space online.
    if (typeof url === "string" && url.startsWith("data:")) return;
    const shownOrigin = selection.originKey(url);
    if (shownOrigin === null || shownOrigin === "null") return;
    delete entry.loadError;
    clearLoadErrorFor({ kind: "space", key: entry.key });
    // The root sign-in page is a page for this Space, but it is not the Space's
    // origin. Keep the saved address, its cookies, and its saved row bound to the
    // Space; a root page must never settle into another entry.
    const ownsPage =
      shownOrigin === entry.origin || selection.canonicalLocalRedirect(entry.origin, url);
    // Only a navigation that committed reaches here: the error page a failed load
    // draws does not.
    ctx.setOnline(entry, true);
    const root = selection.savedRootFor(ctx.model, entry.key);
    if (selection.canonicalRootLogin(root, url)) {
      ctx.rememberRoot(root);
    }
    if (!ownsPage) return;
    entry.origin = shownOrigin;
    const settled = selection.settledRemoteUrl(ctx.model, url);
    if (settled && selection.originKey(settled) === shownOrigin) ctx.settleEntry(entry, settled);
  }

  /**
   * Clears the deployment root's failure once its page commits.
   * @param {unknown} url
   */
  function noteRootPage(url) {
    if (typeof url === "string" && url.startsWith("data:")) return;
    const origin = selection.originKey(url);
    if (origin === null || origin === "null") return;
    ctx.rootLoadError = null;
    clearLoadErrorFor({ kind: "root" });
  }

  /**
   * Points a saved Space at the page it serves now.
   *
   * The key is the address's origin, so settling moves the entry: the same view
   * answers to the new key, and the stored list and the active Space follow. The
   * addresses the shell shows and signs out of are the ones that work.
   * @param {SpaceEntry} entry
   * @param {string} url
   */
  function settleEntry(entry, url) {
    const nextKey = selection.originKey(url);
    if (nextKey === null || nextKey === selection.LOCAL_KEY) return;
    // Only the Space the User left on keeps the last choice: a Space that moved
    // in the background does not become the one a launch opens.
    const wasLast = ctx.model.last === entry.key;
    const settled = selection.withRemote(ctx.model, url);
    ctx.writeModel({ ...settled, last: wasLast ? nextKey : ctx.model.last });
    const wasActive = ctx.activeKey === entry.key;
    // A Space that settles to the origin it really serves keeps the Local
    // Computer controller it already had, under the Space's new key.
    const controller = ctx.computerControllers.get(entry.key);
    if (controller) {
      ctx.computerControllers.delete(entry.key);
      controller.key = nextKey;
      ctx.computerControllers.set(nextKey, controller);
    }
    ctx.spaces.delete(entry.key);
    entry.key = nextKey;
    entry.url = url;
    ctx.spaces.set(nextKey, entry);
    if (wasActive) ctx.activeKey = nextKey;
    ctx.installMenu();
    ctx.applyWindowTitle();
  }

  /** Records whether a Space's page answers.
   * @param {SpaceEntry} entry
   * @param {boolean} online
   */
  function setOnline(entry, online) {
    if (entry.online === online) return;
    entry.online = online;
    ctx.refreshPicker();
  }

  /**
   * Hands an allowed external link to the system browser and logs a failure
   * through the shell log. The allowlist is checked here too so every caller
   * reaches the boundary through the same rule.
   * @param {unknown} value
   */
  function openExternalLink(value) {
    if (!isAllowedExternalLink(value)) return;
    const opened = /** @type {string} */ (value);
    try {
      void Promise.resolve(shell.openExternal(opened)).catch((error) => {
        ctx.log?.("could not open the external link:", errorText(error));
      });
    } catch (error) {
      ctx.log?.("could not open the external link:", errorText(error));
    }
  }

  /**
   * The system clipboard. The composition root's Electron subset does not carry
   * it, so the real main process resolves it lazily; a plain Node test process
   * has no Electron runtime and must never require the Electron package (which
   * would install or spawn the binary). Tests inject it through `electron`.
   * @returns {import("electron").Clipboard | null}
   */
  function systemClipboard() {
    if (injectedClipboard !== null) return injectedClipboard;
    if (loadedClipboard !== null) return loadedClipboard;
    if (!(/** @type {{ versions?: { electron?: string } }} */ (process).versions?.electron)) {
      return null;
    }
    try {
      loadedClipboard = /** @type {any} */ (require("electron"))?.clipboard ?? null;
    } catch {
      loadedClipboard = null;
    }
    return loadedClipboard;
  }

  /** @param {string} text */
  function copyText(text) {
    const clipboard = systemClipboard();
    if (!clipboard) {
      ctx.log?.("could not copy the link address: the clipboard is unavailable");
      return;
    }
    try {
      clipboard.writeText(text);
    } catch (error) {
      ctx.log?.("could not copy the link address:", errorText(error));
    }
  }

  /**
   * The origin and address of the frame the context menu was invoked on.
   * Electron's event params carry the frame object; an opaque (sandboxed)
   * frame serializes its origin as `"null"`, and a detached or missing frame
   * yields no origin so the template builder keeps "Open in Browser" closed.
   * @param {import("./context-menu").ContextMenuParams} params
   */
  function contextMenuFrame(params) {
    let frameOrigin = params.frameOrigin;
    if (frameOrigin === undefined) {
      try {
        frameOrigin = params.frame?.origin ?? null;
      } catch {
        frameOrigin = null;
      }
    }
    let frameURL = typeof params.frameURL === "string" ? params.frameURL : "";
    if (frameURL === "") {
      try {
        frameURL = params.frame?.url ?? "";
      } catch {
        frameURL = "";
      }
    }
    return { frameOrigin, frameURL };
  }

  /**
   * Builds and pops the native context menu for one view's webContents. An
   * empty template means this click has no shell action and no menu appears.
   * The clipboard and image actions act on this view's contents; opening a
   * link goes through the same allowlist and error log as window.open.
   * @param {import("electron").WebContents} contents
   * @param {string} kind
   * @param {import("./context-menu").ContextMenuParams} params
   * @param {{ spaceOrigin?: string | null, rootOrigin?: string | null }} [scope]
   */
  function showContextMenu(contents, kind, params, scope = {}) {
    if (contents.isDestroyed?.()) return;
    if (!Menu || typeof Menu.buildFromTemplate !== "function") return;
    const spaceOrigin = scope.spaceOrigin ?? null;
    const rootOrigin = scope.rootOrigin ?? null;
    const template = buildContextMenuTemplate(
      { ...params, ...contextMenuFrame(params) },
      {
        kind,
        copy: desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName),
        platform: process.platform,
        isAllowedExternalLink,
        isInternalLink: (url) => isInternalViewLink(spaceOrigin, rootOrigin, url, selection),
        copyImageAt: (x, y) => {
          if (!contents.isDestroyed?.()) contents.copyImageAt?.(x, y);
        },
        openExternal: (url) => openExternalLink(url),
        copyText: (text) => copyText(text),
        replaceMisspelling: (suggestion) => {
          if (!contents.isDestroyed?.()) contents.replaceMisspelling?.(suggestion);
        },
        log: (...args) => ctx.log?.(...args),
      },
    );
    if (template.length === 0) return;
    const ownerWindow =
      (typeof BrowserWindow.fromWebContents === "function"
        ? BrowserWindow.fromWebContents(contents)
        : null) ?? ctx.mainWindow;
    const menu = Menu.buildFromTemplate(template);
    menu.popup({
      ...(ownerWindow ? { window: ownerWindow } : {}),
      ...(params.frame ? { frame: params.frame } : {}),
    });
  }

  /**
   * @param {string | null} spaceKey
   * @param {string} value
   * @param {string | null} [viewRoot]
   * @param {string | null} [knownRoot]
   */
  function navigationAllowed(spaceKey, value, viewRoot = null, knownRoot = null) {
    if (viewRoot !== null) return selection.rootNavigationAllowed(viewRoot, value);
    let next;
    try {
      next = new URL(value);
    } catch {
      return false;
    }
    if (next.protocol === ctx.UI_SCHEME && next.hostname === "ui") return spaceKey === null;
    if (spaceKey === null) return false;
    if (next.origin === spaceKey) return true;
    return (
      selection.canonicalLocalRedirect(spaceKey, next.href) ||
      selection.canonicalRootLogin(knownRoot, next.href)
    );
  }

  /** Places the active view and the picker at the window's own size. */
  function layout() {
    if (!ctx.mainWindow) return;
    const [width, height] = ctx.mainWindow.getContentSize();
    const active = ctx.liveView(ctx.activeView());
    if (active) active.setBounds({ x: 0, y: 0, width, height });
    const picker = ctx.pickerView;
    if (ctx.pickerOpen && picker && ctx.liveView(picker)) {
      // Cover the whole window with a transparent overlay so clicking anywhere
      // outside the floating panel dismisses it, and desktop windows keep their
      // true viewport width instead of tripping phone breakpoints.
      picker.setBounds({ x: 0, y: 0, width, height });
      const bounds = ctx.pickerBounds(width, height);
      picker.webContents.send(CHANNELS.spacesLayout, bounds);
    }
  }

  /**
   * @param {number} width
   * @param {number} height
   */
  function shellPickerBounds(width, height) {
    return pickerBounds(width, height, {
      anchor: ctx.pickerAnchor,
      pickerWidth: ctx.PICKER_WIDTH,
      pickerHeight: ctx.PICKER_HEIGHT,
      margin: ctx.PICKER_MARGIN,
      gap: ctx.PICKER_GAP,
    });
  }

  /**
   * @template T
   * @param {T | null | undefined} view
   * @returns {T | null}
   */
  function liveView(view) {
    const candidate =
      /** @type {{ webContents?: { isDestroyed?: () => boolean } } | null | undefined} */ (view);
    return candidate && !candidate.webContents?.isDestroyed?.() ? /** @type {T} */ (view) : null;
  }

  function activeView() {
    if (ctx.errorTarget !== null && ctx.errorView && ctx.liveView(ctx.errorView)) {
      return ctx.errorView;
    }
    if (ctx.rootActive) return ctx.rootView ?? null;
    if (ctx.activeKey === ctx.LAUNCHER_KEY) return ctx.launcherView ?? null;
    const activeKey = ctx.activeKey;
    if (activeKey === null) return null;
    const entry = ctx.spaces.get(activeKey);
    return entry ? entry.view : null;
  }

  /** Shows one view alone, in front of the picker.
   * @param {ViewLike} view
   */
  function attach(view) {
    if (!ctx.mainWindow || !ctx.liveView(view)) return;
    ctx.removeView(view);
    ctx.mainWindow.contentView.addChildView(view);
    for (const known of ctx.allViews()) {
      if (known !== view) ctx.removeView(known);
    }
    notifyDetachedSpaceViews(view);
    const picker = ctx.pickerView;
    if (ctx.pickerOpen && picker && ctx.liveView(picker))
      ctx.mainWindow.contentView.addChildView(picker);
    ctx.layout();
  }

  /** @param {ViewLike | null | undefined} view */
  function removeView(view) {
    if (!ctx.mainWindow || !view) return;
    try {
      ctx.mainWindow.contentView.removeChildView(view);
    } catch {}
  }

  /**
   * Relaxes background throttling on one Space view while that Space holds a
   * live voice call in a hidden window, and restores Electron's default once
   * the call ends. Only Space views are eligible; trusted, root, and picker
   * pages never host voice and are never touched. Repeated calls are no-ops.
   * @param {string} spaceKey
   * @param {boolean} active
   */
  function setSpaceVoiceActive(spaceKey, active) {
    const entry = typeof spaceKey === "string" ? ctx.spaces.get(spaceKey) : undefined;
    const contents = entry?.view?.webContents;
    if (!contents || contents.isDestroyed?.()) return false;
    const wanted = active === true;
    if ((voiceUnthrottledViews.get(contents) === true) === wanted) return true;
    if (typeof contents.setBackgroundThrottling !== "function") return false;
    try {
      contents.setBackgroundThrottling(!wanted);
    } catch {
      return false;
    }
    voiceUnthrottledViews.set(contents, wanted);
    return true;
  }

  function allViews() {
    const views = [];
    if (ctx.launcherView) views.push(ctx.launcherView);
    if (ctx.rootView) views.push(ctx.rootView);
    if (ctx.errorView) views.push(ctx.errorView);
    for (const entry of ctx.spaces.values()) views.push(entry.view);
    if (ctx.pickerView) views.push(ctx.pickerView);
    return views;
  }

  /** @param {{ recovery?: boolean }} [options] */
  function showLauncher(options = {}) {
    if (!ctx.mainWindow) throw new Error("the desktop window is not open");
    let launcher = ctx.liveView(ctx.launcherView);
    if (!launcher) {
      launcher = ctx.createView(ctx.LAUNCHER_URL);
      ctx.launcherView = launcher;
    }
    ctx.rootActive = false;
    ctx.activeKey = ctx.LAUNCHER_KEY;
    clearLoadError();
    const recovery = options?.recovery === true;
    ctx.log(recovery ? "loading the Local Space recovery" : "loading the Space chooser");
    ctx.attach(launcher);
    void launcher.webContents.loadURL(
      launcherPageUrl(false, null, {
        baseUrl: ctx.LAUNCHER_URL,
        locale: ctx.model?.locale,
        fallbackLocale: ctx.pickerLocale,
        recovery,
      }),
    );
    ctx.mainWindow.setTitle(ctx.appIdentity?.productName ?? "Neha");
    ctx.installMenu();
    ctx.maybeCapture();
  }

  /** Shows the trusted recovery page for a Local Space whose saved store refused. */
  function showLocalRecovery() {
    showLauncher({ recovery: true });
  }

  /**
   * Shows the trusted launcher with the Remote Access section focused.
   *
   * The launcher page reads `?remote-access=1` after it loads and scrolls to
   * its section. Only a trusted `neha:` page can receive this URL; a Space page
   * keeps its own address and bridge.
   */
  function showRemoteAccessSettings() {
    // A window hidden in the Dock or behind another app comes forward before
    // the page it shows changes.
    ctx.showMainWindow();
    if (!ctx.mainWindow || ctx.mainWindow.isDestroyed()) return;
    let launcher = ctx.liveView(ctx.launcherView);
    if (!launcher) {
      launcher = ctx.createView(ctx.LAUNCHER_URL);
      ctx.launcherView = launcher;
    }
    const returnKey =
      !ctx.rootActive && ctx.activeKey !== null && ctx.activeKey !== ctx.LAUNCHER_KEY
        ? ctx.activeKey
        : null;
    ctx.rootActive = false;
    ctx.activeKey = ctx.LAUNCHER_KEY;
    clearLoadError();
    ctx.log("loading the Space chooser at Remote Access settings");
    ctx.attach(launcher);
    void launcher.webContents.loadURL(
      launcherPageUrl(true, returnKey, {
        baseUrl: ctx.LAUNCHER_URL,
        locale: ctx.model?.locale,
        fallbackLocale: ctx.pickerLocale,
      }),
    );
    ctx.mainWindow.setTitle(ctx.appIdentity?.productName ?? "Neha");
    ctx.installMenu();
    ctx.maybeCapture();
  }

  /**
   * Clears the active Space when `key` is the Space on screen.
   *
   * A Space whose view closed, was dropped by the catalog, or was removed can
   * no longer be the active one. Returns whether `key` was active so the
   * caller can show the next surface instead of leaving a dead view.
   * @param {string} key
   * @returns {boolean}
   */
  function clearActiveSpace(key) {
    if (ctx.activeKey !== key) return false;
    ctx.activeKey = null;
    return true;
  }

  /**
   * Forgets the Space the root view returns to when that Space is gone.
   * @param {string} key
   */
  function clearRootReturnKey(key) {
    if (ctx.rootReturnKey === key) ctx.rootReturnKey = null;
  }

  // ---------------------------------------------------------------------- space ---

  /**
   * @param {string} value
   * @param {string} [url]
   * @param {string | null} [returnKey]
   * @param {{ rememberRoot?: boolean }} [options]
   */
  async function openRoot(value, url, returnKey = null, options = {}) {
    if (!ctx.mainWindow) throw new Error("the desktop window is not open");
    const root = selection.normalizedRoot(value);
    if (root === null) throw new Error("this Space has no deployment root");
    let target;
    try {
      target = new URL(url ?? `${root}/console`);
    } catch {
      throw new Error("the deployment root address is not valid");
    }
    if (target.origin !== root || target.username || target.password) {
      throw new Error("the deployment root address is not allowed");
    }
    if (returnKey !== null && !selection.rootReturnAllowed(ctx.model, root, returnKey)) {
      throw new Error("the return Space belongs to another deployment");
    }
    // A SingleOrigin Space's Console shares the Space's origin; that origin is
    // not a deployment root whose catalog is read, so it is not remembered.
    if (options.rememberRoot !== false) ctx.rememberRoot(root);
    if (!ctx.rootView || ctx.rootOrigin !== root || ctx.rootView.webContents.isDestroyed()) {
      if (ctx.rootView) ctx.rootView.webContents.close();
      ctx.rootView = ctx.createView(`${root}/`, null, "root");
      ctx.rootOrigin = root;
    }
    const retryingError =
      ctx.errorTarget?.kind === "root" && Boolean(ctx.errorView && ctx.liveView(ctx.errorView));
    ctx.rootReturnKey = returnKey;
    ctx.rootActive = true;
    ctx.activeKey = null;
    if (!retryingError) {
      clearLoadError();
      ctx.attach(ctx.rootView);
    }
    ctx.applyWindowTitle();
    ctx.installMenu();
    try {
      await ctx.rootView.webContents.loadURL(target.href);
      ctx.rootLoadError = null;
      clearLoadErrorFor({ kind: "root" });
    } catch (error) {
      // The root client canonicalizes its login URL with history.replaceState
      // while the first document is still loading. Electron reports that
      // same-document navigation as an aborted load, not a failed root view.
      if (
        /** @type {{ code?: string }} */ (error)?.code !== "ERR_ABORTED" &&
        !rootLoadErrorShowing()
      ) {
        throw error;
      }
      if (rootLoadErrorShowing()) {
        return false;
      }
    }
    ctx.maybeCapture();
    return true;
  }

  /**
   * Retries the active Space or deployment root whose load failed. Only the
   * main process knows the failed address; the error page sends no target.
   */
  async function retryLoadError() {
    const target = ctx.errorTarget;
    if (!target) return false;
    if (target.kind === "space") {
      return (await ctx.showSpace(target.key)) !== false;
    }
    if (target.kind === "root") {
      const failedUrl = ctx.rootLoadError?.failedUrl;
      const root = ctx.rootOrigin;
      if (typeof root !== "string" || typeof failedUrl !== "string") return false;
      return (
        (await ctx.openRoot(root, failedUrl, ctx.rootReturnKey, { rememberRoot: false })) !== false
      );
    }
    return false;
  }

  /**
   * Reloads the active Space or Console view. When `clearCache` is true, drops
   * only that origin's `serviceworkers` and `cachestorage` entries plus the
   * session's HTTP disk cache, preserving login cookies, other Spaces, and all
   * local Space/Computer data.
   * @param {{ clearCache?: boolean }} [options]
   */
  async function reloadActiveView(options = {}) {
    const clearCache = options?.clearCache === true;
    /**
     * @param {import("electron").Session | null | undefined} targetSession
     * @param {unknown} rawUrl
     */
    const clearOriginRenderCache = async (targetSession, rawUrl) => {
      if (!targetSession) return;
      let origin = null;
      try {
        const parsed = new URL(String(rawUrl));
        if (parsed.protocol === "http:" || parsed.protocol === "https:") origin = parsed.origin;
      } catch {
        origin = null;
      }
      if (origin !== null && typeof targetSession.clearStorageData === "function") {
        await Promise.resolve(
          targetSession.clearStorageData({
            origin,
            storages: ["serviceworkers", "cachestorage"],
          }),
        ).catch(() => {});
      }
      if (typeof targetSession.clearCache === "function") {
        await Promise.resolve(targetSession.clearCache()).catch(() => {});
      }
    };

    if (ctx.errorTarget) {
      if (clearCache) {
        if (ctx.errorTarget.kind === "space") {
          const entry = ctx.spaces.get(ctx.errorTarget.key);
          const targetSession =
            (entry?.direct && typeof ctx.directSessionFor === "function"
              ? ctx.directSessionFor(entry.direct)
              : null) ?? session.defaultSession;
          await clearOriginRenderCache(targetSession, entry?.loadError?.failedUrl ?? entry?.url);
        } else if (ctx.errorTarget.kind === "root") {
          await clearOriginRenderCache(
            session.defaultSession,
            ctx.rootLoadError?.failedUrl ?? ctx.rootOrigin,
          );
        }
      }
      return await retryLoadError();
    }

    const view = activeView();
    const contents = view?.webContents;
    if (!contents || contents.isDestroyed?.()) return false;
    const currentUrl = typeof contents.getURL === "function" ? contents.getURL() : "";
    let parsed = null;
    try {
      parsed = new URL(currentUrl);
    } catch {
      parsed = null;
    }
    if (!parsed || (parsed.protocol !== "http:" && parsed.protocol !== "https:")) {
      return false;
    }
    if (clearCache) {
      const targetSession = contents.session ?? session.defaultSession;
      await clearOriginRenderCache(targetSession, currentUrl);
      if (contents.isDestroyed?.()) return false;
      if (typeof contents.reloadIgnoringCache === "function") {
        contents.reloadIgnoringCache();
      } else {
        contents.reload?.();
      }
      return true;
    }
    contents.reload?.();
    return true;
  }

  /** Consumes a validated root handoff in its Space, keeping the code out of the model.
   * @param {{ key: string, url: string, customDomain?: true }} handoff
   * @param {string | null} [rootOrigin]
   */
  async function openRootHandoff(handoff, rootOrigin = ctx.rootOrigin) {
    await ctx.showSpace(handoff.key, handoff.url, true, {
      rootOrigin,
      customDomain: handoff.customDomain === true,
    });
  }

  /** The native menu's way back from Your Spaces to the Space that opened it. */
  async function returnToRootSpace() {
    if (ctx.rootReturnKey === null) return;
    await ctx.showSpace(ctx.rootReturnKey, null, true);
  }

  /**
   * Leaves the Console for the Space that opened it, at `url`.
   *
   * A SingleOrigin deployment serves its Console and its Spaces from one origin,
   * so a Console link back to the Space is an ordinary same-origin navigation.
   * The Space's own bridged view shows the page; the root view, which has no
   * bridge, never renders Space UI.
   * @param {unknown} url
   */
  async function returnToRootSpaceAt(url) {
    const key = ctx.rootReturnKey;
    if (key === null) return;
    const root = selection.singleOriginRootFor(ctx.model, key);
    let target;
    try {
      target = new URL(String(url));
    } catch {
      ctx.log("blocked a navigation to an unknown address");
      return;
    }
    if (
      root === null ||
      !selection.rootNavigationAllowed(root, target.href) ||
      selection.isConsolePath(target.pathname)
    ) {
      ctx.log(`blocked a navigation to ${logs.redactUrl(target.href)}`);
      return;
    }
    await ctx.showSpace(key, null, true);
    const entry = ctx.spaces.get(key);
    if (!entry) return;
    const view = entry.view;
    if (!view) return;
    let current = null;
    try {
      current = new URL(view.webContents.getURL());
    } catch {
      current = null;
    }
    // The Space is already showing the page the Console links back to. Keeping
    // the live page preserves what the User typed; loading it again would drop
    // drafts and repeat the load.
    if (
      current !== null &&
      current.origin === target.origin &&
      current.pathname === target.pathname &&
      current.search === target.search &&
      current.hash === target.hash
    ) {
      return;
    }
    try {
      await view.webContents.loadURL(target.href);
    } catch (error) {
      ctx.logLoadError("could not show that Space page", key, error);
    }
  }

  /** Shows the Space `key` names, loading it when no live view holds it.
   * @param {string} key
   * @param {string | null} [handoffUrl]
   * @param {boolean} [fromRoot]
   * @param {{ rootOrigin?: string | null, customDomain?: boolean, bootstrapProbed?: boolean, fromRestart?: boolean, fragment?: string | null }} [options]
   */
  async function showSpace(key, handoffUrl = null, fromRoot = false, options = {}) {
    if (!ctx.mainWindow) throw new Error("the desktop window is not open");
    const returningFromRoot = fromRoot || ctx.rootActive;
    const handoff = handoffUrl === null ? null : selection.rememberedRemoteUrl(handoffUrl);
    if (handoffUrl !== null && (handoff === null || selection.originKey(handoff) !== key)) {
      throw new Error("the Space handoff address is not allowed");
    }
    let handoffRoot = null;
    let handoffCustomDomain = false;
    if (handoffUrl !== null) {
      const candidate = options.rootOrigin ?? (returningFromRoot ? ctx.rootOrigin : null);
      const validCandidate =
        candidate !== null && candidate !== undefined ? selection.normalizedRoot(candidate) : null;
      if (validCandidate !== null && selection.isDirectSubdomainOf(handoff, validCandidate)) {
        handoffRoot = validCandidate;
      } else if (
        validCandidate !== null &&
        options.customDomain === true &&
        selection.isCustomSpaceOrigin(handoff, validCandidate)
      ) {
        handoffRoot = validCandidate;
        handoffCustomDomain = true;
      } else {
        handoffRoot = selection.savedRootFor(ctx.model, key);
        if (handoffRoot !== null && !selection.isDirectSubdomainOf(handoff, handoffRoot)) {
          handoffCustomDomain = true;
        }
      }
      if (handoffRoot === null) {
        throw new Error("the Space handoff has no deployment root");
      }
    }
    const address =
      key === selection.LOCAL_KEY ? null : (handoff ?? selection.addressOf(ctx.model, key));
    if (key !== selection.LOCAL_KEY && address === null) {
      throw new Error("that Space is not in the saved list");
    }
    const savedRemote =
      key === selection.LOCAL_KEY
        ? null
        : (ctx.model.remotes.find(
            (/** @type {{ url: string }} */ remote) => selection.originKey(remote.url) === key,
          ) ?? null);
    if (handoffCustomDomain && savedRemote !== null) {
      const existingRoot =
        typeof savedRemote.rootOrigin === "string"
          ? selection.normalizedRoot(savedRemote.rootOrigin)
          : null;
      if (
        savedRemote.direct !== undefined ||
        savedRemote.addressMode !== "subdomain" ||
        existingRoot !== handoffRoot
      ) {
        throw new Error("the Space handoff address is not allowed");
      }
    }
    let entry = ctx.spaces.get(key);
    if (key !== selection.LOCAL_KEY) {
      if (handoffRoot !== null) {
        const stamped = selection.setRemoteBootstrap(ctx.model, key, {
          addressMode: "subdomain",
          rootOrigin: handoffRoot,
          ...(handoffCustomDomain ? { customDomain: true } : {}),
        });
        if (stamped !== ctx.model) ctx.writeModel(stamped);
      } else if (!options.bootstrapProbed && (!entry || !entry.online)) {
        const savedEntry = ctx.model.remotes.find(
          (/** @type {{ url: string }} */ remote) => selection.originKey(remote.url) === key,
        );
        // Re-verify a saved SingleOrigin tag as well: earlier builds could save
        // a Local deployment as Hosted SingleOrigin, and only the bootstrap can
        // both confirm Hosted metadata and clear that stale label.
        if (savedEntry && savedEntry.addressMode !== "subdomain" && !savedEntry.direct) {
          const bootstrap = await ctx.fetchSpaceBootstrap(key);
          if (selection.addressOf(ctx.model, key) === null) {
            throw new Error("that Space is not in the saved list");
          }
          if (bootstrap !== null) {
            const stamped = selection.setRemoteBootstrap(ctx.model, key, bootstrap);
            if (stamped !== ctx.model) ctx.writeModel(stamped);
          }
        }
      }
    }
    const knownRoot =
      key === selection.LOCAL_KEY ? null : (handoffRoot ?? selection.savedRootFor(ctx.model, key));
    let url;
    if (key === selection.LOCAL_KEY) {
      url = await ctx.ensureLocalSpace({ fromRestart: options.fromRestart === true });
    } else if (savedRemote?.direct) {
      // A direct Space's stable saved origin names the Space; its bridge child
      // answers on a fresh loopback port each start, so the view loads this
      // start's bridge address while the saved entry keeps the stable key.
      const prepared = await ctx.ensureDirectSpace(key);
      if (!prepared) throw new Error("the direct Space bridge is unavailable");
      url = prepared.url;
      const existing = ctx.spaces.get(key);
      if (existing && existing.url !== url) {
        clearLoadErrorFor({ kind: "space", key: existing.key });
        ctx.removeView?.(existing.view);
        existing.view?.webContents?.close?.();
        ctx.spaces.delete(key);
        if (ctx.activeKey === key) ctx.activeKey = null;
      }
    } else {
      url = address;
    }
    // An address saved by an earlier release may name the Console, including
    // one whose SingleOrigin metadata the probe above just stamped. A Hosted
    // Console shares the Space's origin, so it opens in the bridge-less root
    // view; the shared view (or the native menu) returns to this Space after.
    // When the probe could not prove a topology (an N-1 server during a rolling
    // upgrade), a Console address must still never load in the bridged view:
    // the Space root is the only page that is safe under every topology.
    let targetUrl = url;
    if (url !== null && key !== selection.LOCAL_KEY) {
      const sharedRoot = selection.singleOriginRootFor(ctx.model, key);
      let savedPath = null;
      try {
        savedPath = new URL(url).pathname;
      } catch {
        savedPath = null;
      }
      if (savedPath !== null && selection.isConsolePath(savedPath)) {
        if (sharedRoot !== null) {
          return await ctx.openRoot(sharedRoot, url, key, { rememberRoot: false });
        }
        const origin = selection.originKey(url);
        targetUrl = origin === null ? null : `${origin}/`;
      }
    }
    entry = ctx.spaces.get(key);
    let fresh = false;
    if (!entry) {
      entry = {
        key,
        view: null,
        waiting: 0,
        lastUsed: 0,
        url: targetUrl ?? key,
        origin: selection.originKey(targetUrl ?? key),
        online: true,
        ...(savedRemote?.direct ? { direct: savedRemote.direct } : {}),
      };
      entry.view = ctx.createView(entry.url, entry, "space", knownRoot);
      ctx.watchTitle(entry);
      ctx.spaces.set(key, entry);
      ctx.spaceMonitor?.onResident(key);
      fresh = true;
    } else if (handoff !== null) {
      entry.url = handoff;
      entry.origin = key;
    } else if (savedRemote?.direct) {
      entry.direct = savedRemote.direct;
    }
    const view = entry.view;
    if (!view) throw new Error("the Space view is unavailable");
    const retryingError =
      ctx.errorTarget?.kind === "space" &&
      ctx.errorTarget.key === entry.key &&
      Boolean(ctx.errorView && ctx.liveView(ctx.errorView));
    entry.lastUsed = Date.now();
    ctx.rootActive = false;
    ctx.activeKey = key;
    ctx.broadcastCompanionState?.();
    if (!retryingError) {
      clearLoadError();
      ctx.attach(view);
    }
    // A hidden Space may have reached the root sign-in while another Space was
    // on screen. Returning to it moves that sign-in into the independent root
    // view before the root can hand a code back.
    if (!fresh && handoff === null) {
      const current = view.webContents.getURL();
      const root = selection.savedRootFor(ctx.model, entry.key);
      if (root !== null && selection.canonicalRootLogin(root, current)) {
        if (options.fragment === "add-computer") entry.pendingFragment = "add-computer";
        ctx.writeModel({ ...ctx.model, last: entry.key });
        return await ctx.openRoot(root, current, entry.key);
      }
    }
    // A live view keeps the page it reached. Loading its address again would
    // revisit the invitation that page consumed, or drop what the User typed. A
    // Space whose last load failed is the exception: coming back is the retry.
    const requestedAddComputer = options.fragment === "add-computer";
    let loadedWithFragment = false;
    if (fresh || !entry.online || entry.loadError !== undefined || handoff !== null) {
      entry.loading = true;
      if (handoffRoot !== null) entry.handoffRoot = handoffRoot;
      const fragment =
        handoffUrl === null &&
        (requestedAddComputer ||
          (key === selection.LOCAL_KEY && options.fragment === "connect-phone"))
          ? options.fragment
          : null;
      loadedWithFragment = fragment === "add-computer";
      const target = handoffUrl ?? entry.url;
      try {
        await view.webContents.loadURL(
          fragment === null ? target : initialLoadUrl(target, fragment),
          handoffUrl === null ? undefined : { httpReferrer: `${handoffRoot}/` },
        );
        delete entry.loadError;
        clearLoadErrorFor({ kind: "space", key: entry.key });
      } catch (error) {
        // The root redirect was prevented before the Space loaded it. The root
        // view owns the rest of that navigation now. A Console handoff may still
        // be waiting on its topology probe before it can name the root view.
        if (entry.consoleProbe) await entry.consoleProbe;
        if (entry.rootRedirect) {
          delete entry.loadError;
        } else if (loadErrorShowingFor(entry)) {
          // The trusted error page now owns the window; returning false lets
          // retryLoadError report that the reload did not recover while
          // keeping callers from replacing it with the launcher.
          delete entry.pendingFragment;
          return false;
        } else {
          delete entry.pendingFragment;
          throw error;
        }
      } finally {
        entry.loading = false;
        delete entry.handoffRoot;
      }
    } else if (requestedAddComputer && !view.webContents.isDestroyed()) {
      const liveUrl = view.webContents.getURL?.() ?? "";
      if (!ctx.isSetupPath(liveUrl)) {
        view.webContents.send(CHANNELS.spaceOpenAddComputer);
      }
    }
    const rootRedirect = entry.rootRedirect;
    delete entry.rootRedirect;
    if (rootRedirect) {
      if (requestedAddComputer) entry.pendingFragment = "add-computer";
      const savedRoot = selection.savedRootFor(ctx.model, entry.key);
      // A SingleOrigin Console shares the Space's origin; the Console opens
      // there, but that origin is not a deployment root worth remembering.
      const sharedConsoleOrigin = selection.singleOriginRootFor(ctx.model, entry.key);
      const root = savedRoot ?? knownRoot ?? sharedConsoleOrigin;
      if (root !== null) {
        const returnKey = selection.rootReturnAllowed(ctx.model, root, entry.key)
          ? entry.key
          : null;
        if (returnKey !== null) ctx.writeModel({ ...ctx.model, last: entry.key });
        return await ctx.openRoot(root, rootRedirect, returnKey, {
          rememberRoot: savedRoot !== null || knownRoot !== null,
        });
      }
    }
    // If an add-computer request survived a Subdomain root login redirect,
    // deliver it now that the returning handoff loaded the Space page.
    if (entry.pendingFragment === "add-computer") {
      delete entry.pendingFragment;
      if (!loadedWithFragment && !view.webContents.isDestroyed()) {
        const liveUrl = view.webContents.getURL?.() ?? "";
        if (!ctx.isSetupPath(liveUrl)) {
          view.webContents.send(CHANNELS.spaceOpenAddComputer);
        }
      }
    }
    ctx.evictBeyondCap();
    // Loading the page may have settled the address to the host the Space serves,
    // which moves the entry's key: the saved last choice follows the entry.
    ctx.writeModel(
      handoff === null
        ? { ...ctx.model, last: entry.key }
        : selection.withRemote(ctx.model, handoff, {
            addressMode: "subdomain",
            rootOrigin: handoffRoot,
            ...(handoffCustomDomain ? { customDomain: true } : {}),
          }),
    );
    if (key !== selection.LOCAL_KEY) ctx.log(`opened the remote Space at ${entry.key}`);
    ctx.applyWindowTitle();
    ctx.installMenu();
    ctx.pushAttention();
    ctx.maybeCapture();
    if (returningFromRoot) {
      ctx.rootReturnKey = null;
      ctx.refreshSpaceLists();
      void ctx.syncCatalog(true).then(() => ctx.refreshSpaceLists());
    }
    return true;
  }
  /**
   * @param {SpaceEntry} entry
   */
  function watchTitle(entry) {
    const view = entry.view;
    if (!view) return;
    view.webContents.on(
      "page-title-updated",
      (/** @type {{ preventDefault(): void }} */ event, /** @type {unknown} */ title) => {
        event.preventDefault();
        const parsed = parseSpaceTitle(title);
        entry.waiting = parsed ? parsed.waiting : 0;
        if (ctx.activeKey === entry.key) ctx.applyWindowTitle();
        ctx.pushAttention();
        ctx.refreshPicker();
      },
    );
  }

  function applyWindowTitle() {
    if (!ctx.mainWindow) return;
    const appName = ctx.appIdentity?.productName ?? "Neha";
    if (ctx.rootActive) {
      ctx.mainWindow.setTitle(desktopMessages(ctx.effectiveLocale(), appName).windowRootTitle);
      return;
    }
    if (ctx.activeKey === ctx.LAUNCHER_KEY) {
      ctx.mainWindow.setTitle(appName);
      return;
    }
    const activeKey = ctx.activeKey;
    if (activeKey === null) {
      ctx.mainWindow.setTitle(appName);
      return;
    }
    const entry = ctx.spaces.get(activeKey);
    const label = ctx.labelFor(activeKey);
    const waiting = entry?.waiting ?? 0;
    ctx.mainWindow.setTitle(label ? formatSpaceTitle(label, waiting, appName) : appName);
  }

  /** Safely updates the OS dock/taskbar badge count with total waiting Bots. */
  /** @param {number} total */
  function updateBadgeCount(total) {
    if (typeof app.setBadgeCount !== "function") return;
    try {
      app.setBadgeCount(Math.max(0, Math.floor(total)));
    } catch {
      // Desktop environments without badge support must not break attention updates.
    }
  }

  /** Tells the active Space how much work waits in the others, and updates the OS badge. */
  function pushAttention() {
    let totalWaiting = 0;
    let otherWaiting = 0;
    for (const [key, entry] of ctx.spaces) {
      totalWaiting += entry.waiting;
      if (key !== ctx.activeKey) otherWaiting += entry.waiting;
    }
    if (ctx.spaceMonitor) {
      for (const [key, monitored] of ctx.spaceMonitor.allStates()) {
        if (ctx.spaces.has(key)) continue;
        totalWaiting += monitored.waiting;
        if (key !== ctx.activeKey) otherWaiting += monitored.waiting;
      }
    }
    updateBadgeCount(totalWaiting);
    const activeKey = ctx.activeKey;
    if (activeKey === null) return;
    const entry = ctx.spaces.get(activeKey);
    if (!entry || !entry.view || !ctx.mainWindow) return;
    // The label rides along: a User who renames the Space on screen sees the chip
    // and the window title change without the page reloading.
    entry.view.webContents.send(CHANNELS.spaceAttention, {
      waiting: otherWaiting,
      label: ctx.labelFor(activeKey),
    });
  }

  function refreshPicker() {
    if (!ctx.pickerView || ctx.pickerView.webContents.isDestroyed()) return;
    ctx.pickerView.webContents.send(CHANNELS.spacesChanged);
  }

  /** Tells every trusted list that its rows changed. */
  function refreshSpaceLists() {
    ctx.refreshPicker();
    if (ctx.launcherView && !ctx.launcherView.webContents.isDestroyed()) {
      ctx.launcherView.webContents.send(CHANNELS.spacesChanged);
    }
  }

  /** Update state belongs only to the two trusted `neha:` pages. */
  function evictBeyondCap() {
    let evicted = false;
    while (ctx.spaces.size > ctx.MAX_RESIDENT) {
      const live = [...ctx.spaces.values()].map((entry) => ({
        key: entry.key,
        lastUsed: entry.lastUsed,
      }));
      const key = selection.evictionVictim(live, ctx.activeKey);
      if (key === null) break;
      const entry = ctx.spaces.get(key);
      if (!entry) break;
      ctx.log(`dropping the saved view for ${key}`);
      // Seed the lightweight background monitor with the last known waiting
      // count before dropping the live view so the first poll baselines active
      // IDs without re-showing OS notifications that the page already showed.
      ctx.spaceMonitor?.seedEvicted(key, entry.waiting);
      ctx.spaces.delete(key);
      entry.view?.webContents.close();
      evicted = true;
    }
    if (evicted) ctx.spaceMonitor?.sync();
  }

  /**
   * Reads the Spaces the Account can open at each deployment root it already
   * knows, and folds them into this computer's list. A root without a session or
   * a reachable answer is left alone; the local list is still usable.
   * @param {string} origin
   * @param {string | null} [onlyName]
   */
  async function clearSpaceCookies(origin, onlyName = null) {
    try {
      const cookies = await session.defaultSession.cookies.get({ url: origin });
      for (const cookie of cookies) {
        if (onlyName === null && !selection.isSpaceCookie(cookie.name)) continue;
        if (onlyName !== null && cookie.name !== onlyName) continue;
        await session.defaultSession.cookies.remove(origin, cookie.name);
      }
      return true;
    } catch (error) {
      ctx.log(
        "could not clear the Space's cookies:",
        /** @type {{ message?: string }} */ (error).message,
      );
      return false;
    }
  }

  function spaceEntries() {
    /** @type {Record<string, any>} */
    const waiting = {};
    /** @type {Record<string, any>} */
    const online = {};
    if (ctx.spaceMonitor) {
      for (const [key, monitored] of ctx.spaceMonitor.allStates()) {
        waiting[key] = monitored.waiting;
        online[key] = monitored.online;
      }
    }
    for (const entry of ctx.spaces.values()) {
      waiting[entry.key] = entry.waiting;
      online[entry.key] = entry.online;
    }
    const visibility =
      typeof ctx.computerSpaceVisibility === "function" ? ctx.computerSpaceVisibility() : {};
    /** @type {Record<string, any>} */
    const thisComputer = {};
    /** @type {Record<string, any>} */
    const computerOnline = {};
    for (const [key, state] of Object.entries(visibility)) {
      thisComputer[key] = state?.thisComputer === true;
      computerOnline[key] = state?.computerOnline === true;
    }
    return {
      spaces: selection.spaceEntries(ctx.model, {
        activeKey: ctx.activeKey,
        waiting,
        online,
        thisComputer,
        computerOnline,
        localLabel: desktopMessages(ctx.effectiveLocale()).menuThisComputer,
        localHost: ctx.localOrigin ? new URL(ctx.localOrigin).host : "",
      }),
      last: ctx.model.last,
    };
  }

  // --------------------------------------------------------------- local computer ---

  /** The controller for one Space key, created when the shell first needs it.
   * @param {{ x: number, y: number, height?: number } | null} anchor
   * @param {unknown} [locale]
   */
  async function openPicker(anchor, locale = null) {
    if (!ctx.mainWindow) return;
    const savedLocale = validLocale(ctx.model?.locale);
    const safeLocale = validLocale(locale);
    if (savedLocale === null && safeLocale !== null) {
      setPickerLocale(safeLocale);
    }
    const effectivePickerLocale = savedLocale ?? safeLocale ?? ctx.pickerLocale;
    const existingPicker = ctx.pickerView;
    const picker = existingPicker ?? ctx.createView(ctx.SPACES_URL);
    if (!existingPicker) {
      ctx.pickerView = picker;
      // The panel floats over the Space's page; everything around it is transparent.
      picker.setBackgroundColor("#00000000");
      picker.webContents.on("did-finish-load", () => {
        ctx.refreshPicker();
        if (ctx.pickerOpen && ctx.mainWindow && ctx.liveView(picker)) {
          const [width, height] = ctx.mainWindow.getContentSize();
          picker.webContents.send(CHANNELS.spacesLayout, ctx.pickerBounds(width, height));
        }
      });
    }
    ctx.pickerAnchor = anchor ?? null;
    ctx.pickerOpen = true;
    ctx.pickerGeneration += 1;
    const [width, height] = ctx.mainWindow.getContentSize();
    const bounds = ctx.pickerBounds(width, height);
    const base = ctx.activeView() ?? ctx.launcherView;
    if (base) ctx.attach(base);
    else ctx.mainWindow.contentView.addChildView(picker);
    await picker.webContents.loadURL(pickerPageUrl(bounds, effectivePickerLocale, ctx.SPACES_URL));
    if (!ctx.pickerOpen || !ctx.liveView(picker)) return;
    ctx.layout();
    picker.webContents.focus();
  }

  /**
   * Records the language the picker was opened with when the User follows
   * the system language. `null` clears the remembered fallback.
   * @param {unknown} locale
   * @returns {"en-US" | "zh-CN" | null}
   */
  function setPickerLocale(locale) {
    ctx.pickerLocale = validLocale(locale);
    return ctx.pickerLocale;
  }

  function closePicker() {
    if (!ctx.pickerOpen) return;
    ctx.pickerOpen = false;
    ctx.pickerGeneration += 1;
    ctx.pickerAnchor = null;
    ctx.removeView(ctx.pickerView);
    const active = ctx.activeView();
    if (active) {
      active.webContents.focus();
      return;
    }
    const next = selection.nextAfterRemoval(ctx.model);
    if (next)
      void ctx.showSpace(next).catch(async (error) => {
        if (
          next === selection.LOCAL_KEY &&
          (error?.spaceRefused === true || ctx.localSpaceRecovery?.spaceRefused === true)
        ) {
          ctx.showMainWindow();
          await ctx.showLocalRecovery();
        } else {
          ctx.logLoadError("cannot open that Space", next, error);
        }
      });
    else void ctx.showLauncher();
  }

  // ----------------------------------------------------------------------- menu ---

  return {
    activeView,
    allViews,
    applyWindowTitle,
    attach,
    clearSpaceCookies,
    clearActiveSpace,
    clearRootReturnKey,
    closePicker,
    createView,
    createWindow,
    evictBeyondCap,
    isAllowedExternalLink,
    layout,
    liveView,
    navigationAllowed,
    notePage,
    openPicker,
    openRoot,
    openRootHandoff,
    pickerBounds: shellPickerBounds,
    pushAttention,
    refreshPicker,
    refreshSpaceLists,
    reloadActiveView,
    removeView,
    returnToRootSpace,
    returnToRootSpaceAt,
    retryLoadError,
    setSpaceVoiceActive,
    setOnline,
    setPickerLocale,
    settleEntry,
    showLauncher,
    showLocalRecovery,
    showMainWindow,
    showRemoteAccessSettings,
    showSpace,
    spaceEntries,
    watchTitle,
  };
}

module.exports = Object.assign(createWindows, {
  DARK_WINDOW_GROUND,
  ERROR_PAGE_PALETTE,
  LIGHT_WINDOW_GROUND,
  WINDOW_HIDDEN_EVENT,
  audioOnlyMediaTypes,
  clipboardWriteAllowed,
  escapeHtml,
  initialLoadUrl,
  isAllowedExternalLink,
  isAllowedMailto,
  isCompanionBarUrl,
  isInternalViewLink,
  isLoopbackHostname,
  launcherPageUrl,
  loadErrorPage,
  mediaCheckAllowed,
  mediaRequestAllowed,
  permissionOrigin,
  permissionRequesterOrigin,
  pickerBounds,
  pickerPageUrl,
});
