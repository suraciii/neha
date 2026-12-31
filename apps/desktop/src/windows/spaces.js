// Space and deployment-root view switching: opening, settling, retrying, and
// reloading the active view, plus the trusted Space list and eviction.

const { CHANNELS } = require("../ipc-channels");
const { messages: desktopMessages } = require("../i18n");
const { initialLoadUrl } = require("./policies");

/**
 * @param {import("../shell-context").ShellDeps & {
 *   state: import("./state").WindowState,
 *   api: Record<string, any>,
 * }} deps
 */
function createWindowSpaces({ ctx, electron, lib, state, api }) {
  const { session } = electron;
  const { URL, logs, selection } = lib;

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
      state.setRootView(ctx.createView(`${root}/`, null, "root"), root);
    }
    const rootView = ctx.rootView;
    if (!rootView) throw new Error("the deployment root view is unavailable");
    const retryingError =
      ctx.errorTarget?.kind === "root" && Boolean(ctx.errorView && ctx.liveView(ctx.errorView));
    state.activateRoot(returnKey);
    if (!retryingError) {
      api.clearLoadError();
      ctx.attach(rootView);
    }
    ctx.applyWindowTitle();
    ctx.installMenu();
    try {
      await rootView.webContents.loadURL(target.href);
      api.clearRootLoadError();
      api.clearLoadErrorFor({ kind: "root" });
    } catch (error) {
      // The root client canonicalizes its login URL with history.replaceState
      // while the first document is still loading. Electron reports that
      // same-document navigation as an aborted load, not a failed root view.
      if (
        /** @type {{ code?: string }} */ (error)?.code !== "ERR_ABORTED" &&
        !api.rootLoadErrorShowing()
      ) {
        throw error;
      }
      if (api.rootLoadErrorShowing()) {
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

    const view = api.activeView();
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
      } else if (!options.bootstrapProbed && !entry?.online) {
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
        api.clearLoadErrorFor({ kind: "space", key: existing.key });
        ctx.removeView?.(existing.view);
        existing.view?.webContents?.close?.();
        ctx.spaces.delete(key);
        state.clearActiveKey(key);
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
    state.activateSpace(key);
    ctx.broadcastCompanionState?.();
    if (!retryingError) {
      api.clearLoadError();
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
        api.clearLoadErrorFor({ kind: "space", key: entry.key });
      } catch (error) {
        // The root redirect was prevented before the Space loaded it. The root
        // view owns the rest of that navigation now. A Console handoff may still
        // be waiting on its topology probe before it can name the root view.
        if (entry.consoleProbe) await entry.consoleProbe;
        if (entry.rootRedirect) {
          delete entry.loadError;
        } else if (api.loadErrorShowingFor(entry)) {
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
      state.clearRootReturn();
      ctx.refreshSpaceLists();
      void ctx.syncCatalog(true).then(() => ctx.refreshSpaceLists());
    }
    return true;
  }

  /**
   * Moves a resident Space entry to its settled origin key.
   * @param {string} fromKey
   * @param {string} toKey
   * @param {string} [url]
   */
  function rekeySpace(fromKey, toKey, url) {
    const entry = ctx.spaces.get(fromKey);
    if (!entry) return null;
    if (fromKey !== toKey) {
      ctx.spaces.delete(fromKey);
      entry.key = toKey;
      ctx.spaces.set(toKey, entry);
    }
    if (url !== undefined) entry.url = url;
    return entry;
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

  return {
    clearSpaceCookies,
    evictBeyondCap,
    openRoot,
    openRootHandoff,
    refreshSpaceLists,
    rekeySpace,
    reloadActiveView,
    returnToRootSpace,
    returnToRootSpaceAt,
    retryLoadError,
    showSpace,
    spaceEntries,
  };
}

module.exports = { createWindowSpaces };
