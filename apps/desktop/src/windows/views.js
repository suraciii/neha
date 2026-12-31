// Window views: creation, navigation guards, page settlement, context menus,
// and the attach/remove/layout primitives. Every page kind keeps the same
// trust boundary as the preload bridge.

const { WINDOW_HIDDEN_SCRIPT } = require("./policies");

/**
 * @typedef {import("./policies").SpaceEntry} SpaceEntry
 * @typedef {import("./policies").ViewLike} ViewLike
 * @typedef {{
 *   getActiveIndex?: () => number,
 *   getEntryAtIndex?: (index: number) => { url?: unknown } | null | undefined,
 *   length?: (() => number) | number,
 *   goBack?: () => void,
 *   goForward?: () => void,
 * }} SpaceNavigationHistory
 */

/**
 * @param {import("../shell-context").ShellDeps & {
 *   state: import("./state").WindowState,
 *   permissions: import("./permissions").WindowPermissions,
 *   errors: import("./errors").WindowErrors,
 *   contextMenu: { openExternalLink: (url: string) => void, showContextMenu: Function },
 *   api: Record<string, any>,
 * }} deps
 */
function createWindowViews({ ctx, electron, lib, state, permissions, errors, contextMenu, api }) {
  const { WebContentsView, session } = electron;
  const { URL, logs, parseSpaceTitle, path, selection } = lib;

  /** Space views whose background throttling this shell relaxed for a call. */
  const voiceUnthrottledViews = new WeakMap();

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
      permissions.installPermissionHandlersFor(viewSession);
      permissions.disableServiceWorkersForSession(viewSession);
    }
    const view = new WebContentsView({
      webPreferences: {
        session: viewSession ?? session.defaultSession,
        contextIsolation: true,
        sandbox: true,
        nodeIntegration: false,
        preload: path.join(__dirname, "..", "preload.js"),
        additionalArguments,
        // Only a Space hosts a voice call. Starting one from the companion
        // Bar while the main window is hidden needs audio to start without a
        // gesture on the Space page; trusted, root, and foreign pages keep
        // Electron's default.
        ...(kind === "space" ? { autoplayPolicy: "no-user-gesture-required" } : {}),
      },
    });
    const contents = view.webContents;
    permissions.rememberPageKind(contents, kind);
    contents.setWindowOpenHandler((/** @type {{ url: string }} */ options) => {
      contextMenu.openExternalLink(options.url);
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
      contextMenu.showContextMenu(contents, kind, params, {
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
        errors.handleLoadFailure(view, kind, entry, failedUrl);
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
    api.clearLoadErrorFor({ kind: "space", key: entry.key });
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
    api.clearRootLoadError();
    api.clearLoadErrorFor({ kind: "root" });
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
    const previousKey = entry.key;
    const wasActive = ctx.activeKey === previousKey;
    // A Space that settles to the origin it really serves keeps the Local
    // Computer controller and resident Space entry it already had, under the
    // Space's new key.
    ctx.rekeyController?.(previousKey, nextKey);
    const rekeyed = ctx.rekeySpace
      ? ctx.rekeySpace(previousKey, nextKey, url)
      : api.rekeySpace?.(previousKey, nextKey, url);
    if (!rekeyed) {
      entry.key = nextKey;
      entry.url = url;
    }
    if (wasActive) state.settleActiveKey(previousKey, nextKey);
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

  /**
   * The http(s) origin of a Space page address, or null for anything else.
   * @param {unknown} value
   * @returns {string | null}
   */
  function spaceHttpOrigin(value) {
    if (typeof value !== "string" || value.trim() === "") return null;
    let parsed;
    try {
      parsed = new URL(value);
    } catch {
      return null;
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    return parsed.origin === "null" ? null : parsed.origin;
  }

  /**
   * The origin the active Space page is on. The live page URL is authoritative;
   * an empty URL falls back to the Space entry's own address.
   * @param {import("electron").WebContents} contents
   * @param {SpaceEntry} entry
   * @returns {string | null}
   */
  function currentSpaceOrigin(contents, entry) {
    const current = typeof contents.getURL === "function" ? contents.getURL() : "";
    if (typeof current === "string" && current.trim() !== "") return spaceHttpOrigin(current);
    return spaceHttpOrigin(entry?.origin) ?? spaceHttpOrigin(entry?.key);
  }

  /**
   * Whether a history entry is an ordinary same-origin Space SPA page the
   * shell may return to. The strict pathname allowlist keeps auth, login,
   * console, and every other entry out of Space history navigation.
   * @param {unknown} value
   * @param {string} origin
   * @returns {boolean}
   */
  function spaceHistoryTargetAllowed(value, origin) {
    if (typeof value !== "string" || value.trim() === "") return false;
    let parsed;
    try {
      parsed = new URL(value);
    } catch {
      return false;
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return false;
    if (parsed.username !== "" || parsed.password !== "") return false;
    if (parsed.origin !== origin) return false;
    return (
      parsed.pathname === "/" ||
      parsed.pathname === "/settings" ||
      parsed.pathname.startsWith("/settings/")
    );
  }

  /**
   * Moves the active Space view's web history one entry back or forward only
   * when the target entry is an ordinary same-origin Space SPA page. Launcher,
   * root, error, and trusted pages never move; an out-of-range or disallowed
   * target leaves the history untouched and returns false.
   * @param {-1 | 1} delta
   * @returns {boolean}
   */
  function navigateSpaceHistory(delta) {
    if (ctx.errorTarget) return false;
    if (ctx.rootActive) return false;
    if (ctx.activeKey === null || ctx.activeKey === ctx.LAUNCHER_KEY) return false;
    const entry = ctx.spaces.get(ctx.activeKey);
    const view = activeView();
    if (!entry || !view || view !== entry.view) return false;
    const live = liveView(view);
    if (!live) return false;
    const contents = live.webContents;
    if (!contents || contents.isDestroyed?.()) return false;
    const history = /** @type {SpaceNavigationHistory | null | undefined} */ (
      /** @type {unknown} */ (contents.navigationHistory)
    );
    if (!history) return false;
    const navigate = delta < 0 ? history.goBack : history.goForward;
    if (typeof navigate !== "function") return false;
    const getActiveIndex = history.getActiveIndex;
    const getEntryAtIndex = history.getEntryAtIndex;
    if (typeof getActiveIndex !== "function" || typeof getEntryAtIndex !== "function") {
      return false;
    }
    const activeIndex = getActiveIndex.call(history);
    if (typeof activeIndex !== "number" || !Number.isInteger(activeIndex) || activeIndex < 0) {
      return false;
    }
    const length = typeof history.length === "function" ? history.length() : history.length;
    if (typeof length !== "number" || !Number.isInteger(length) || length <= 0) return false;
    const targetIndex = activeIndex + delta;
    if (targetIndex <= -1 || targetIndex >= length) return false;
    let target;
    try {
      target = getEntryAtIndex.call(history, targetIndex);
    } catch {
      return false;
    }
    const targetUrl = target?.url;
    if (typeof targetUrl !== "string" || targetUrl.trim() === "") return false;
    const origin = currentSpaceOrigin(contents, entry);
    if (origin === null) return false;
    if (!spaceHistoryTargetAllowed(targetUrl, origin)) return false;
    navigate.call(history);
    return true;
  }

  /** @returns {boolean} */
  function goBack() {
    return navigateSpaceHistory(-1);
  }

  /** @returns {boolean} */
  function goForward() {
    return navigateSpaceHistory(1);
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

  return {
    activeView,
    allViews,
    attach,
    createView,
    goBack,
    goForward,
    liveView,
    navigationAllowed,
    notePage,
    noteRootPage,
    removeView,
    setOnline,
    setSpaceVoiceActive,
    settleEntry,
    watchTitle,
    notifyDetachedSpaceViews,
    notifyWindowHidden,
  };
}

module.exports = { createWindowViews };
