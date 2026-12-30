// Session permission handlers and Service Worker blocking for Space pages.
// One module owns which origins a Space page may hold, and every partition the
// shell creates receives the same handlers.

const {
  clipboardWriteAllowed,
  mediaCheckAllowed,
  mediaRequestAllowed,
  permissionOrigin,
  permissionRequesterOrigin,
  permissionRequesterValue,
} = require("./policies");

/**
 * @param {import("../shell-context").ShellDeps} deps
 */
function createWindowPermissions({ ctx, electron, lib }) {
  const { session, systemPreferences } = electron;
  const { URL, process, selection } = lib;
  /** @type {WeakMap<object, string>} */
  const viewPageKinds = new WeakMap();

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
   * Remembers which page kind the shell created for one webContents.
   * @param {unknown} contents
   * @param {string} kind
   */
  function rememberPageKind(contents, kind) {
    if (contents && typeof contents === "object") viewPageKinds.set(contents, kind);
  }

  return {
    disableServiceWorkersForSession,
    installPermissionHandlers,
    installPermissionHandlersFor,
    rememberPageKind,
  };
}

/** @typedef {ReturnType<typeof createWindowPermissions>} WindowPermissions */

module.exports = { createWindowPermissions };
