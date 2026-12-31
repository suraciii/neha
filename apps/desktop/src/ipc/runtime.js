// The shared shell helpers every IPC domain reads: sender authorization, the
// active Space's Workspace and File access, downloads, notifications, and
// remote connection. Domain modules receive this object from the composition
// entry rather than re-deriving security checks.

const { CHANNELS } = require("../ipc-channels");
const { spaceEndpoints } = require("../generated/endpoints");
const {
  MAX_LIVE_NOTIFICATIONS,
  allowNotification,
  decorateSpaceTitle,
  notificationFrom,
} = require("../notifications");
const { Readable } = require("node:stream");
const { pipeline } = require("node:stream/promises");
const {
  DOWNLOAD_TIMEOUT_MS,
  MAX_DOWNLOAD_BYTES,
  SPACE_EXPORT_DEFAULT_NAME,
  SPACE_EXPORT_TIMEOUT_MS,
  mountProblem,
  safeFileName,
} = require("./helpers");

/**
 * @typedef {import("../shell-context").ShellContext} ShellContext
 * @typedef {import("electron").IpcMainInvokeEvent} IpcInvokeEvent
 */

/**
 * @param {import("../shell-context").ShellDeps} deps
 */
function createIpcRuntime({ ctx, electron, lib }) {
  const { dialog, ipcMain, session, shell, Notification } = electron;
  const { URL, fs, localComputerId, pairingWorkspace, path, randomBytes, selection } = lib;
  // Notifications the User has not dismissed yet; the operating system may
  // collect an object the main process no longer holds. The set is bounded so
  // a page that notifies repeatedly cannot grow it.
  const liveNotifications = new Set();
  // Recent notifications by Space, Chat, and title; the page supplies the
  // words, so the shell bounds and rate limits them.
  const notifiedAt = new Map();
  /**
   * @param {unknown} sender
   */
  function keyOf(sender) {
    for (const entry of ctx.spaces.values()) {
      if (entry.view?.webContents === sender) return entry.key;
    }
    return null;
  }

  /**
   * Whether this Space is the Local Space or a Space already paired to this
   * machine. A pairing record names the Space's origin, so every call reads the
   * saved pairing instead of trusting a cached flag.
   * @param {string} key
   */
  function mayPickLocalFolder(key) {
    if (key === selection.LOCAL_KEY) return true;
    const origin = ctx.spaceOriginFor(key);
    if (origin === null || origin === undefined) return false;
    for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
      if (!file) continue;
      if (localComputerId(ctx.binaryPath(), file, origin)) return true;
    }
    return false;
  }

  /** The deployment root a sender's saved Space owns, never a renderer claim.
   * @param {unknown} sender
   */
  function rootForSender(sender) {
    const key = ctx.keyOf(sender);
    if (key === null) return null;
    const root = selection.savedRootFor(ctx.model, key) ?? ctx.spaces.get(key)?.handoffRoot ?? null;
    return root === null ? null : { key, root };
  }

  /**
   * @param {unknown} sender
   */
  function isTrustedPage(sender) {
    if (ctx.launcherView && ctx.launcherView.webContents === sender) return true;
    if (ctx.pickerView && ctx.pickerView.webContents === sender) return true;
    if (ctx.errorView && ctx.errorView.webContents === sender) return true;
    return false;
  }

  /**
   * Whether the event's frame is its webContents' main frame.
   *
   * The frame itself is required: no fallback to the webContents URL (a
   * subframe's message must not borrow its page's identity), and its routing
   * and process must be those of the webContents' main frame. Electron copies
   * the main frame's identity onto a frame that was recreated, so equal ids
   * count as the same frame.
   * @param {IpcInvokeEvent} event
   */
  function isMainFrameSender(event) {
    const frame = event.senderFrame;
    if (!frame) return false;
    if (typeof frame.isDestroyed === "function" && frame.isDestroyed()) return false;
    const mainFrame = event.sender.mainFrame;
    if (!mainFrame) return false;
    if (frame !== mainFrame) {
      const sameProcess =
        typeof frame.processId === "number" &&
        typeof mainFrame.processId === "number" &&
        frame.processId === mainFrame.processId;
      const sameRouting =
        typeof frame.routingId === "number" &&
        typeof mainFrame.routingId === "number" &&
        frame.routingId === mainFrame.routingId;
      if (!sameProcess || !sameRouting) return false;
    }
    return true;
  }

  /**
   * Whether an event comes from the main frame of a trusted `neha:` page.
   *
   * The frame's own URL must be this shell's `neha:` scheme and `ui` host.
   * @param {IpcInvokeEvent} event
   */
  function isTrustedUiSender(event) {
    if (!ctx.isTrustedPage(event.sender)) return false;
    if (typeof event.senderFrame?.url !== "string") return false;
    if (!isMainFrameSender(event)) return false;
    try {
      const parsed = new URL(event.senderFrame.url);
      return parsed.protocol === `${ctx.UI_SCHEME}:` && parsed.hostname === "ui";
    } catch {
      return false;
    }
  }

  /**
   * Whether an event comes from the trusted Local Space recovery page.
   * @param {IpcInvokeEvent} event
   */
  function isRecoveryPageSender(event) {
    if (!ctx.launcherView || ctx.launcherView.webContents !== event.sender) return false;
    try {
      return new URL(String(event.senderFrame?.url ?? "")).searchParams.get("recovery") === "1";
    } catch {
      return false;
    }
  }

  /**
   * Whether an event comes from the main frame of one of this shell's Spaces.
   *
   * Fail-closed: the sender must be a Space this shell created, and the event
   * must name that page's own main frame. A missing `senderFrame` or `mainFrame`,
   * a destroyed frame, and a subframe (different routing id) all refuse, so an
   * iframe cannot borrow its page's preferences bridge.
   * @param {IpcInvokeEvent} event
   */
  function isSpaceMainFrameSender(event) {
    return ctx.keyOf(event.sender) !== null && isMainFrameSender(event);
  }

  /**
   * Whether the event's own frame is alive and still shows the origin belonging
   * to `key`.
   *
   * The frame is read from the event rather than from any cached page URL: a
   * page that navigated while a native dialog was open is no longer the page
   * that asked for it.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   */
  function senderFrameBelongsToSpace(event, key) {
    const frame = event.senderFrame;
    if (!frame) return false;
    if (typeof frame.isDestroyed === "function" && frame.isDestroyed()) return false;
    if (typeof frame.url !== "string" || frame.url === "") return false;
    const origin = ctx.spaceOriginFor(key);
    if (typeof origin !== "string" || origin === "") return false;
    return selection.originKey(frame.url) === origin;
  }

  /**
   * The Space key owned by `event`'s main frame, or null when the event has no
   * live main frame, comes from a subframe, or has navigated away from that
   * Space's origin.
   * @param {IpcInvokeEvent} event
   */
  function spaceKeyForMainFrame(event) {
    const key = ctx.keyOf(event.sender);
    if (key === null) return null;
    if (!isMainFrameSender(event)) return null;
    if (!senderFrameBelongsToSpace(event, key)) return null;
    return key;
  }

  /**
   * Whether a Space page may open the native folder picker now: its own main
   * frame is on the Space's origin, the window shows that Space and is visible
   * (not hidden to the tray or Dock), and this machine can pick a folder for it
   * at all.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   */
  function mayOpenFolderPickerNow(event, key) {
    if (!isSpaceMainFrameSender(event)) return false;
    const frame = event.senderFrame;
    if (!frame || (typeof frame.isDestroyed === "function" && frame.isDestroyed())) return false;
    if (ctx.activeKey !== key || ctx.rootActive) return false;
    if (ctx.mainWindow && (ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible()))
      return false;
    if (!senderFrameBelongsToSpace(event, key)) return false;
    return mayPickLocalFolder(key);
  }

  /**
   * Whether an event comes from the active Space's own main frame.
   *
   * File open and Save As belong to the Space the User is looking at: the
   * frame must be that Space's own origin and the window must not show another
   * Space or a deployment root. Pairing this machine is not required: a signed-in
   * Hosted Space's own Files are still its own.
   * @param {IpcInvokeEvent} event
   * @param {string | null} key
   */
  function mayUseSpaceFilesNow(event, key) {
    if (key === null || ctx.keyOf(event.sender) !== key) return false;
    if (!isSpaceMainFrameSender(event)) return false;
    if (ctx.activeKey !== key || ctx.rootActive) return false;
    // A page hidden to the tray or Dock must not open or reveal a local File.
    if (ctx.mainWindow && (ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible()))
      return false;
    return senderFrameBelongsToSpace(event, key);
  }

  /**
   * The Workspace the pairing table saves for one Space.
   *
   * A Local Space opens its default before the first pairing; every other
   * Space must have a saved pairing, which `mayPickLocalFolder` already
   * required. The renderer never names this path.
   * @param {string} key
   */
  function authoritativeWorkspace(key) {
    const origin = ctx.spaceOriginFor(key);
    if (typeof origin !== "string" || origin === "") return null;
    for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
      if (!file) continue;
      try {
        const saved = pairingWorkspace(ctx.binaryPath(), file, origin);
        if (saved !== null) return saved;
      } catch (error) {
        ctx.log("the saved Workspace could not be read:", messageOf(error));
      }
    }
    return key === selection.LOCAL_KEY ? ctx.localComputerWorkspace() : null;
  }

  /** The private profile directory that holds Files opened from Spaces. */
  function openedFilesRoot() {
    return path.join(ctx.userDataDir(), "opened-files");
  }

  /** Removes Files left from an earlier open; called at startup and quit. */
  function clearOpenedFiles() {
    try {
      fs.rmSync(openedFilesRoot(), { recursive: true, force: true });
    } catch {
      // A profile that cannot be cleared must not block startup or quit.
    }
  }

  /**
   * The mount-point refusal for one Workspace, or null when reachable.
   *
   * A path and its real target are both checked, as the daemon does: a Workspace
   * named through a link into an unmounted volume is still unreachable.
   * @param {unknown} workspace
   */
  function workspaceMountProblem(workspace) {
    const value = typeof workspace === "string" ? workspace : "";
    const stat = (/** @type {string} */ value) => fs.statSync(value);
    const problem = mountProblem(value, process.platform, stat);
    if (problem !== null) return problem;
    let resolved;
    try {
      resolved = fs.realpathSync(value);
    } catch {
      return null;
    }
    if (resolved === value) return null;
    return mountProblem(resolved, process.platform, stat);
  }

  /**
   * Creates `directory` as a private 0700 directory, refusing a link or a
   * directory this user cannot secure: the shared temp root is predictable, so
   * another local account could pre-create it.
   * @param {string} directory
   */
  function ensurePrivateDirectory(directory) {
    fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
    const stats = fs.lstatSync(directory);
    if (stats.isSymbolicLink() || !stats.isDirectory()) {
      throw new Error("the opened-File directory is not a directory");
    }
    try {
      fs.chmodSync(directory, 0o700);
    } catch (error) {
      if (process.platform !== "win32") throw error;
    }
  }

  /** The body of a download as a Node stream, whether web or iterable.
   * @param {unknown} body
   * @returns {any}
   */
  function bodyStream(body) {
    const candidate = /** @type {any} */ (body);
    if (candidate && typeof candidate.getReader === "function") return Readable.fromWeb(candidate);
    if (candidate && typeof candidate[Symbol.asyncIterator] === "function") return candidate;
    throw new Error("the download had no body");
  }

  /** Streams a download into a new 0600 file, bounded in bytes and time.
   * @param {Response} response
   * @param {string} target
   * @param {AbortSignal} signal
   * @param {number} [maxBytes]
   */
  async function writeDownload(response, target, signal, maxBytes = MAX_DOWNLOAD_BYTES) {
    const declared = Number(response.headers?.get?.("content-length") ?? "");
    if (Number.isFinite(declared) && declared > maxBytes) {
      try {
        await response.body?.cancel?.();
      } catch {}
      throw new Error("the download is larger than the limit");
    }
    let bytes = 0;
    await pipeline(
      bodyStream(response.body),
      /** @param {AsyncIterable<any>} chunks */
      async function* (chunks) {
        for await (const chunk of chunks) {
          bytes += chunk?.byteLength ?? chunk?.length ?? 0;
          if (bytes > maxBytes) throw new Error("the download is larger than the limit");
          yield chunk;
        }
      },
      fs.createWriteStream(target, { flags: "wx", mode: 0o600 }),
      signal ? { signal } : {},
    );
  }

  /**
   * Fetches one resource from the Space's own origin with this page's session.
   *
   * The origin comes from the shell's saved Space, never from the renderer;
   * redirects are refused so the session cookie cannot follow a cross-origin
   * answer. The response body stays a stream for the caller to write to disk.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   * @param {string} route
   * @param {string} accept
   * @param {number} timeoutMs
   */
  async function downloadSpaceResource(event, key, route, accept, timeoutMs) {
    const origin = ctx.spaceOriginFor(key);
    if (typeof origin !== "string" || origin === "") throw new Error("this Space has no origin");
    let parsed;
    try {
      parsed = new URL(origin);
    } catch {
      throw new Error("the Space origin is not usable");
    }
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      throw new Error("the Space origin is not HTTP");
    }
    const senderSession = event.sender?.session;
    const fetcher =
      senderSession && typeof senderSession.fetch === "function"
        ? senderSession
        : session.defaultSession;
    const signal = AbortSignal.timeout(timeoutMs);
    const response = await fetcher.fetch(`${parsed.origin}${route}`, {
      redirect: "error",
      headers: { accept },
      signal,
    });
    if (!response.ok || !response.body) {
      throw new Error(`the Space answered ${response.status}`);
    }
    return { response, signal };
  }

  /**
   * Downloads one File from the Space's own origin with this page's session.
   *
   * The origin comes from the shell's saved Space, never from the renderer;
   * redirects are refused so the session cookie cannot follow a cross-origin
   * answer.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   * @param {string} fileId
   */
  async function downloadSpaceFile(event, key, fileId) {
    return downloadSpaceResource(
      event,
      key,
      spaceEndpoints.filesById(fileId),
      "*/*",
      DOWNLOAD_TIMEOUT_MS,
    );
  }

  /**
   * Downloads this Space's verified export archive from its own origin with
   * this page's session. The archive is a gzip tar stream and can be large, so
   * callers write it to disk instead of buffering it.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   */
  async function downloadSpaceExport(event, key) {
    return downloadSpaceResource(
      event,
      key,
      spaceEndpoints.spaceExport,
      "application/gzip",
      SPACE_EXPORT_TIMEOUT_MS,
    );
  }

  /**
   * Downloads one Chat's or readable Group's Markdown export from this Space.
   * @param {IpcInvokeEvent} event
   * @param {string} key
   * @param {string} chatId
   */
  async function downloadChatExport(event, key, chatId) {
    return downloadSpaceResource(
      event,
      key,
      spaceEndpoints.chatsByChatExport(chatId),
      "text/markdown, text/plain, */*",
      DOWNLOAD_TIMEOUT_MS,
    );
  }

  /** The Markdown name the native save dialog proposes for a Chat export.
   * @param {unknown} value
   */
  function chatExportFileName(value) {
    const requested =
      typeof value === "string" && value.trim() !== "" ? value.trim() : "neha-chat-export.md";
    const named = /\.md$/i.test(requested) ? requested : `${requested}.md`;
    return safeFileName(named);
  }

  /** The archive name the native dialog proposes: one safe `.tar.gz` file name.
   * @param {unknown} value
   */
  function spaceExportFileName(value) {
    const requested =
      typeof value === "string" && value.trim() !== "" ? value.trim() : SPACE_EXPORT_DEFAULT_NAME;
    const named = /\.tar\.gz$/i.test(requested) ? requested : `${requested}.tar.gz`;
    return safeFileName(named);
  }

  /**
   * The companion window role for one main-frame `neha:` UI event, or null.
   * The main-frame and scheme check runs once for every companion IPC handler.
   * @param {IpcInvokeEvent} event
   * @returns {"bar" | "orb" | "picker" | null}
   */
  function companionSenderRole(event) {
    const role = ctx.companionWindowRole?.(event.sender);
    if (!role || !isMainFrameSender(event)) return null;
    // Navigation cannot promote an Orb or Picker to a Bar.
    const page = event.senderFrame?.url?.split("?", 1)[0];
    return page === `${ctx.UI_SCHEME}://ui/companion-${role}.html` ? role : null;
  }

  /** @param {IpcInvokeEvent} event */
  function isCompanionUiSender(event) {
    return companionSenderRole(event) !== null;
  }

  // Every action each companion document actually sends. A compromised overlay
  // cannot invoke another surface's actions.
  /** @type {Record<"bar" | "orb" | "picker", Set<string>>} */
  const COMPANION_ACTIONS = {
    bar: new Set([
      "cancelDictation",
      "closeBar",
      "endBarDrag",
      "moveBar",
      "openChat",
      "openExternal",
      "openMain",
      "openSettings",
      "pickerCancel",
      "pickerOpenSettings",
      "pickerRemoveContext",
      "pickerToggle",
      "resetBarPosition",
      "resizeBar",
      "selectBot",
      "sendMessage",
      "setBarDictating",
      "setBarDrafting",
      "setBarPinned",
      "setVoiceMuted",
      "startBarDrag",
      "startVoice",
      "stopVoice",
      "stopReply",
      "switchSpace",
      "transcribeDictation",
    ]),
    orb: new Set(["moveOrb", "openOrbMenu", "saveOrbPosition", "startOrbDrag", "toggleBarFromOrb"]),
    picker: new Set([
      "pickerCancel",
      "pickerHover",
      "pickerSelect",
      "pickerSelectRect",
      "pickerStep",
      "setPickerDragging",
    ]),
  };

  /**
   * @param {"bar" | "orb" | "picker"} role
   * @param {unknown} action
   */
  function isCompanionActionAllowed(role, action) {
    const type =
      action && typeof action === "object" ? /** @type {{ type?: unknown }} */ (action).type : null;
    return typeof type === "string" && COMPANION_ACTIONS[role].has(type);
  }

  /** The one check every preference handler applies before reading or writing.
   * @param {IpcInvokeEvent} event
   */
  function isPreferenceSender(event) {
    return isTrustedUiSender(event) || isSpaceMainFrameSender(event);
  }

  /** Updater IPC is trusted-page-only and still checks the sender frame's scheme.
   * @param {IpcInvokeEvent} event
   */
  function isUpdaterSender(event) {
    return isTrustedUiSender(event);
  }

  /** The deployment root the picker may open: its current Space first, then a recorded root. */
  function pickerRoot() {
    const active = ctx
      .spaceEntries()
      .spaces.find((/** @type {{ active?: boolean, key: string }} */ space) => space.active);
    if (active) {
      const root = selection.savedRootFor(ctx.model, active.key);
      if (root !== null) return { root, key: active.key };
    }
    for (const value of [...(ctx.model.roots ?? [])].reverse()) {
      const root = selection.normalizedRoot(value);
      if (root !== null) return { root, key: null };
    }
    return null;
  }

  /** @param {unknown} error */
  function messageOf(error) {
    return /** @type {{ message?: string }} */ (error)?.message || String(error);
  }

  /**
   * Starts the system-browser sign-in when the deployment asks for one, then
   * saves the Space. Shared by the launcher and the Spaces picker so both wait
   * on the same remote-login flow.
   * @param {string} target
   * @param {(() => boolean) | null} [stillWanted]
   */
  async function connectRemoteSpace(target, stillWanted = null) {
    const classified = selection.classifySpaceInput(target);
    if (classified !== null && classified.kind === "direct") {
      // A connect code or a mixed link's #p2p= pairs this computer through
      // `neha bridge`; no browser sign-in is involved. The code stays in the
      // shell and the bridge's private file, never in a URL or a log line.
      if (stillWanted !== null && !stillWanted()) return { ok: false };
      try {
        const result = await ctx.pairDirectSpace(classified.code, stillWanted);
        if (result?.ok !== true) return { ok: false };
        return { ok: true };
      } catch (error) {
        ctx.log("could not connect to the direct Space:", messageOf(error));
        return { ok: false, code: "spaces.add.failed", message: messageOf(error) };
      }
    }
    const token = {};
    try {
      const began = await ctx.beginRemoteConnect(target, token);
      if (began.status === "superseded") return { ok: false };
      if (stillWanted !== null && !stillWanted()) {
        // The caller went away while the Space was probed: stop only this
        // request's browser wait and never switch to the Space it would add.
        if (began.status === "waiting") ctx.cancelRemoteLogin(token);
        return { ok: false };
      }
      if (began.status === "waiting") {
        return { ok: false, waiting: true, host: began.host };
      }
      if (began.status === "failed") {
        return {
          ok: false,
          code: "spaces.add.browser_failed",
          message: "the browser did not open",
        };
      }
      await ctx.addRemoteSpace(target, began.bootstrap);
      return { ok: true };
    } catch (error) {
      ctx.logLoadError("could not connect to the Space", selection.originKey(target), error);
      return { ok: false, code: "spaces.add.failed", message: messageOf(error) };
    }
  }

  /**
   * Shows one native OS notification for a Space, shared between resident Space
   * pages (`desktop:space-notify`) and the lightweight non-resident Space
   * monitor (`space-monitor.js`). Both paths share the same rate-limit table,
   * live notification retention cap, and click-to-open navigation handler.
   *
   * @param {string} key
   * @param {unknown} payload
   * @param {{ spaceLabel?: string }} [options]
   */
  function showSpaceNotification(key, payload, options = {}) {
    if (typeof Notification !== "function" || !Notification.isSupported()) return false;
    const parsed = notificationFrom(payload);
    if (parsed === null) return false;
    const { title: rawTitle, body, chat, thread, message } = parsed;
    if (!allowNotification(notifiedAt, key, chat, rawTitle, Date.now())) return false;
    const title = options.spaceLabel ? decorateSpaceTitle(rawTitle, options.spaceLabel) : rawTitle;
    const notification = new Notification({ title, body });
    liveNotifications.add(notification);
    while (liveNotifications.size > MAX_LIVE_NOTIFICATIONS) {
      const oldest = liveNotifications.values().next().value;
      if (oldest === undefined) break;
      liveNotifications.delete(oldest);
    }
    const forget = () => liveNotifications.delete(notification);
    notification.on("close", forget);
    notification.on("failed", forget);
    notification.on("click", async () => {
      forget();
      ctx.showMainWindow();
      try {
        // A recycled Space is recreated here; never read the old entry.
        await ctx.showSpace(key);
      } catch (error) {
        ctx.logLoadError("cannot open that Space", key, error);
      }
      if (ctx.rootActive) return;
      const view = ctx.spaces.get(key)?.view;
      if (view && !view.webContents.isDestroyed()) {
        const target = thread ? { chat, thread, message } : { chat, message };
        view.webContents.send(CHANNELS.notificationOpen, target);
      }
    });
    // Constructing a Notification only prepares it; the operating system shows
    // nothing until this call.
    notification.show();
    return true;
  }

  return {
    ctx,
    ipcMain,
    dialog,
    session,
    shell,
    Notification,
    URL,
    fs,
    path,
    selection,
    localComputerId,
    pairingWorkspace,
    randomBytes,
    authoritativeWorkspace,
    chatExportFileName,
    clearOpenedFiles,
    companionSenderRole,
    connectRemoteSpace,
    downloadChatExport,
    downloadSpaceExport,
    downloadSpaceFile,
    ensurePrivateDirectory,
    isCompanionActionAllowed,
    isCompanionUiSender,
    isPreferenceSender,
    isRecoveryPageSender,
    isSpaceMainFrameSender,
    isTrustedPage,
    isTrustedUiSender,
    isUpdaterSender,
    keyOf,
    mayOpenFolderPickerNow,
    mayPickLocalFolder,
    mayUseSpaceFilesNow,
    messageOf,
    openedFilesRoot,
    pickerRoot,
    rootForSender,
    senderFrameBelongsToSpace,
    showSpaceNotification,
    spaceExportFileName,
    spaceKeyForMainFrame,
    workspaceMountProblem,
    writeDownload,
  };
}

/** @typedef {ReturnType<typeof createIpcRuntime>} IpcRuntime */

module.exports = { createIpcRuntime };
