// Pure window URL, permission, and error-page policy. These rules depend only
// on their inputs (plus the shared selection and locale helpers), so tests
// exercise them without an Electron runtime.

const { validLocale } = require("../i18n");
const defaultSelection = require("../selection");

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
 * @typedef {import("../shell-context").ShellContext} ShellContext
 * @typedef {{ key: string, view: import("electron").WebContentsView | null, origin: string | null, url: string, waiting: number, online: boolean, lastUsed: number, handoffRoot?: string | null, loading?: boolean, rootRedirect?: string | null, pendingFragment?: string | null, consoleProbe?: Promise<void> | null, loadError?: { failedUrl: string }, direct?: import("../selection").DirectEntry }} SpaceEntry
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

module.exports = {
  DARK_WINDOW_GROUND,
  ERROR_PAGE_PALETTE,
  LIGHT_WINDOW_GROUND,
  WINDOW_HIDDEN_EVENT,
  WINDOW_HIDDEN_SCRIPT,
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
  permissionRequesterValue,
  pickerBounds,
  pickerPageUrl,
};
