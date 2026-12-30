// Trusted load-error page orchestration. The failed view stays alive
// underneath; only the trusted `neha://ui` error page carries the exits.

const { messages: desktopMessages, validLocale } = require("../i18n");
const { loadErrorPage } = require("./policies");

/**
 * @typedef {import("./policies").SpaceEntry} SpaceEntry
 * @typedef {import("./policies").ViewLike} ViewLike
 */

/**
 * @param {import("../shell-context").ShellDeps & { api: Record<string, any> }} deps
 */
function createWindowErrors({ ctx, electron, lib, api }) {
  const { nativeTheme } = electron;
  const ERROR_PAGE_URL = "data:text/html;charset=utf-8,";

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
    const active = api.activeView();
    if (active && active !== ctx.errorView && ctx.liveView(active)) ctx.attach(active);
  }

  /**
   * Whether a Space's failure already left a readable error on screen.
   * @param {SpaceEntry} entry
   */
  function loadErrorShowingFor(entry) {
    if (ctx.errorTarget?.kind === "space" && ctx.errorTarget.key === entry.key) return true;
    return entry.loadError !== undefined && api.activeView() === entry.view;
  }

  /** Whether the deployment root's failure already left a readable error. */
  function rootLoadErrorShowing() {
    if (ctx.errorTarget?.kind === "root") return true;
    return ctx.rootLoadError != null && api.activeView() === ctx.rootView;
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
      if (api.activeView() !== view) return;
      if (!showTrustedLoadError({ kind: "root" })) showStaticLoadError(contents, failedUrl);
      return;
    }
    if (entry) {
      entry.loadError = { failedUrl: String(failedUrl) };
      if (api.activeView() !== view) return;
      if (!showTrustedLoadError({ kind: "space", key: entry.key })) {
        showStaticLoadError(contents, failedUrl);
      }
      return;
    }
    showStaticLoadError(contents, failedUrl);
  }

  function clearRootLoadError() {
    ctx.rootLoadError = null;
  }

  return {
    clearLoadError,
    clearLoadErrorFor,
    clearRootLoadError,
    handleLoadFailure,
    loadErrorShowingFor,
    rootLoadErrorShowing,
    showStaticLoadError,
    showTrustedLoadError,
  };
}

/** @typedef {ReturnType<typeof createWindowErrors>} WindowErrors */

module.exports = { createWindowErrors };
