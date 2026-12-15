// The shell's IPC surface.
//
// Every channel is authorized here against the view it came from: trusted
// launcher and Spaces pages, a Space's own narrow bridge, or a deployment root
// that gets nothing. A handler only reads its arguments and calls ctx.

const { CHANNELS } = require("./ipc-channels");
const { validLocale } = require("./i18n");
const {
  MAX_LIVE_NOTIFICATIONS,
  allowNotification,
  notificationFrom,
} = require("./notifications");

/**
 * The shared shell every domain module reads and writes: configuration, live
 * state, and the functions the modules call by name. The composition root
 * assembles it from this file and the module exports.
 * @typedef {import("./shell-context").ShellContext} ShellContext
 */

/**
 * @param {{ ctx: ShellContext, electron: Record<string, any>, lib: Record<string, any> }} deps
 */
module.exports = function createIpc({ ctx, electron, lib }) {
  const { dialog, ipcMain, protocol, session, Notification } = electron;
  const { URL, fs, localComputerId, path, randomBytes, selection } = lib;
  const LOCAL_ONBOARDING_FILE = "local-onboarding.json";
  // Notifications the User has not dismissed yet; the operating system may
  // collect an object the main process no longer holds. The set is bounded so
  // a page that notifies repeatedly cannot grow it.
  const liveNotifications = new Set();
  // The last notification each Space asked for; the page supplies the words,
  // so the shell rate limits them.
  const notifiedAt = new Map();
function keyOf(sender) {
  for (const entry of ctx.spaces.values()) {
    if (entry.view.webContents === sender) return entry.key;
  }
  return null;
}

/** The file that records the Local Space onboarding for this desktop profile. */
function onboardingFile() {
  return path.join(ctx.userDataDir(), LOCAL_ONBOARDING_FILE);
}

/**
 * Whether the Local Space onboarding has not been completed for this profile.
 *
 * A missing, unreadable, or corrupt file is pending: the onboarding is shown
 * again instead of skipped on a damaged record. The file is read on each call
 * so a completion written by another window is seen without a restart.
 */
function localOnboardingPending() {
  try {
    const body = JSON.parse(fs.readFileSync(onboardingFile(), "utf8"));
    return body?.completed !== true;
  } catch {
    return true;
  }
}

/**
 * Records the Local Space onboarding as completed for this profile.
 *
 * The file is written beside its final name and moved into place, so a crash
 * or two windows completing together leaves a whole file, never a truncated
 * one. Either writer records the same completed state, so the last move wins.
 */
function completeLocalOnboarding() {
  const file = onboardingFile();
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const temporary = path.join(
    path.dirname(file),
    `.${path.basename(file)}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`,
  );
  try {
    const descriptor = fs.openSync(temporary, "w", 0o600);
    try {
      fs.writeFileSync(descriptor, JSON.stringify({ completed: true }, null, 2));
      fs.fsyncSync(descriptor);
    } finally {
      fs.closeSync(descriptor);
    }
    fs.renameSync(temporary, file);
  } catch (error) {
    try { fs.rmSync(temporary, { force: true }); } catch {}
    throw error;
  }
}

/**
 * Whether this Space is the Local Space or a Space already paired to this
 * machine. A pairing record names the Space's origin, so every call reads the
 * saved pairing instead of trusting a cached flag.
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

/** The deployment root a sender's saved Space owns, never a renderer claim. */
function rootForSender(sender) {
  const key = ctx.keyOf(sender);
  if (key === null) return null;
  const root = selection.savedRootFor(ctx.model, key) ?? ctx.spaces.get(key)?.handoffRoot ?? null;
  return root === null ? null : { key, root };
}

function isTrustedPage(sender) {
  if (ctx.launcherView && ctx.launcherView.webContents === sender) return true;
  if (ctx.pickerView && ctx.pickerView.webContents === sender) return true;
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
 * Whether an event comes from the main frame of one of this shell's Spaces.
 *
 * Fail-closed: the sender must be a Space this shell created, and the event
 * must name that page's own main frame. A missing `senderFrame` or `mainFrame`,
 * a destroyed frame, and a subframe (different routing id) all refuse, so an
 * iframe cannot borrow its page's preferences bridge.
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
 * Whether a Space page may open the native folder picker now: its own main
 * frame is on the Space's origin, the window shows that Space and is visible
 * (not hidden to the tray or Dock), and this machine can pick a folder for it
 * at all.
 */
function mayOpenFolderPickerNow(event, key) {
  if (!isSpaceMainFrameSender(event)) return false;
  const frame = event.senderFrame;
  if (!frame || (typeof frame.isDestroyed === "function" && frame.isDestroyed())) return false;
  if (ctx.activeKey !== key || ctx.rootActive) return false;
  if (ctx.mainWindow && (ctx.mainWindow.isDestroyed() || !ctx.mainWindow.isVisible())) return false;
  if (!senderFrameBelongsToSpace(event, key)) return false;
  return mayPickLocalFolder(key);
}

/** Whether the event comes from the Local Space page's own live main frame. */
function isLocalSpacePageSender(event) {
  if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) return false;
  if (!isSpaceMainFrameSender(event)) return false;
  return senderFrameBelongsToSpace(event, selection.LOCAL_KEY);
}

/** The one check every preference handler applies before reading or writing. */
function isPreferenceSender(event) {
  return isTrustedUiSender(event) || isSpaceMainFrameSender(event);
}

/** Updater IPC is trusted-page-only and still checks the sender frame's scheme. */
function isUpdaterSender(event) {
  return isTrustedUiSender(event);
}

/** The deployment root the picker may open: its current Space first, then a recorded root. */
function pickerRoot() {
  const active = ctx.spaceEntries().spaces.find((space) => space.active);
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

function registerIpc() {
  ipcMain.handle(CHANNELS.hostedRoot, async (event) => {
    return ctx.rootForSender(event.sender)?.root ?? null;
  });

  ipcMain.handle(CHANNELS.openYourSpaces, async (event) => {
    const source = ctx.rootForSender(event.sender);
    if (source === null) return { ok: false, message: "this page has no deployment root" };
    try {
      await ctx.openRoot(source.root, `${source.root}/`, source.key);
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.spacesRoot, (event) => {
    if (!ctx.isTrustedPage(event.sender)) return null;
    return ctx.pickerRoot()?.root ?? null;
  });

  ipcMain.handle(CHANNELS.spacesOpenRoot, async (event) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const target = ctx.pickerRoot();
    if (target === null) return { ok: false, message: "this app has no deployment root" };
    try {
      await ctx.openRoot(target.root, `${target.root}/`, target.key);
      ctx.closePicker();
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.chooseLocal, async (event) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    try {
      // This machine is the Local Space's execution environment: opening the
      // Space always starts its Local Computer.
      await ctx.openLocalSpace();
      return { ok: true };
    } catch (error) {
      ctx.logLoadError("the local Space did not open", selection.LOCAL_KEY, error);
      void ctx.stopController(ctx.computerController(selection.LOCAL_KEY), { force: true });
      await ctx.stopSpace();
      ctx.localUrl = null;
      ctx.localOrigin = null;
      await ctx.showLauncher();
      ctx.showLocalStartFailure(error);
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.connectRemote, async (event, url) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const target = String(url);
    try {
      // A Space whose root has no session signs in through the browser: the
      // shell's own view cannot finish a cross-origin provider redirect.
      const began = await ctx.beginRemoteConnect(target);
      if (began.status === "waiting") {
        return { ok: false, waiting: true, host: began.host };
      }
      if (began.status === "failed") {
        return { ok: false, message: "the browser did not open" };
      }
      await ctx.addRemoteSpace(target, began.bootstrap);
      return { ok: true };
    } catch (error) {
      ctx.logLoadError("could not connect to the Space", selection.originKey(target), error);
      return { ok: false, message: error?.message || String(error) };
    }
  });

  // The browser approval a remote sign-in waits on. The launcher learns the
  // outcome so it can explain a refusal; an approval replaces this page.
  ipcMain.handle(CHANNELS.remoteLoginWait, (event) => {
    if (!isTrustedUiSender(event)) return { status: "idle" };
    return ctx.waitRemoteLogin();
  });

  ipcMain.handle(CHANNELS.remoteLoginCancel, (event) => {
    if (!isTrustedUiSender(event)) return { status: "idle" };
    return ctx.cancelRemoteLogin();
  });

  // Remote Access belongs to the trusted launcher. Its probe runs here, in the
  // main process, and its configuration never crosses into a Space page.
  ipcMain.handle(CHANNELS.remoteAccess, (event) => {
    if (!isTrustedUiSender(event)) return null;
    return ctx.remoteAccessView();
  });

  ipcMain.handle(CHANNELS.remoteAccessSet, async (event, config) => {
    if (!isTrustedUiSender(event)) {
      return { ok: false, message: "this page cannot change Remote Access" };
    }
    try {
      return await ctx.setRemoteAccess(config);
    } catch (error) {
      return { ok: false, message: error?.message || "Remote Access could not be saved" };
    }
  });

  ipcMain.handle(CHANNELS.remoteAccessTest, async (event, origin) => {
    if (!isTrustedUiSender(event)) return { ok: false, reason: "invalid" };
    return ctx.testRemoteAccess(origin);
  });

  // The trusted pages' list. A Space page never reaches these.
  ipcMain.handle(CHANNELS.spacesList, async (event) => {
    if (!ctx.isTrustedPage(event.sender)) return { spaces: [], last: null };
    const answer = ctx.spaceEntries();
    void ctx.syncCatalog().then((changed) => {
      if (changed) ctx.refreshSpaceLists();
    });
    return answer;
  });

  ipcMain.handle(CHANNELS.spacesOpen, async (event, key) => {
    if (!ctx.isTrustedPage(event.sender)) return;
    ctx.closePicker();
    const target = String(key);
    try {
      await ctx.showSpace(target);
    } catch (error) {
      ctx.logLoadError("cannot open that Space", target, error);
      await ctx.showLauncher();
    }
  });

  ipcMain.handle(CHANNELS.spacesAdd, async (event, url) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    try {
      await ctx.addRemoteSpace(String(url));
      ctx.closePicker();
      ctx.installMenu();
      return { ok: true };
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });

  ipcMain.handle(CHANNELS.spacesRemove, async (event, key) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const result = await ctx.removeSpace(String(key));
    ctx.installMenu();
    return result;
  });

  ipcMain.handle(CHANNELS.spacesRename, async (event, key, label) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const result = ctx.renameSpace(String(key), String(label ?? ""));
    ctx.installMenu();
    return result;
  });

  ipcMain.handle(CHANNELS.spacesSync, async (event) => {
    if (!ctx.isTrustedPage(event.sender)) return { ok: false };
    const changed = await ctx.syncCatalog(true);
    if (changed) ctx.refreshSpaceLists();
    return { ok: true, changed };
  });

  ipcMain.handle(CHANNELS.spacesClose, (event) => {
    if (!ctx.isTrustedPage(event.sender)) return;
    ctx.closePicker();
  });

  // The language and time zone are this computer's settings, so only the
  // trusted pages and a Space's main frame may read or change them. A disk
  // failure is reported as a refusal instead of an uncaught IPC rejection.
  ipcMain.handle(CHANNELS.getPreferences, (event) => {
    if (!isPreferenceSender(event)) return null;
    return ctx.preferencesView();
  });

  ipcMain.handle(CHANNELS.setLocale, (event, locale, options) => {
    if (!isPreferenceSender(event)) return { ok: false };
    try {
      return ctx.setLocale(locale, options);
    } catch (error) {
      ctx.log("the interface language could not be saved:", error?.message || String(error));
      return { ok: false };
    }
  });

  ipcMain.handle(CHANNELS.setTimeZone, (event, timeZone) => {
    if (!isPreferenceSender(event)) return { ok: false };
    try {
      return ctx.setTimeZone(timeZone);
    } catch (error) {
      ctx.log("the time zone could not be saved:", error?.message || String(error));
      return { ok: false };
    }
  });

  // A Space page's own narrow methods.
  ipcMain.handle(CHANNELS.spaceOpenPicker, (event, rect, locale) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return;
    if (ctx.pickerOpen) {
      ctx.closePicker();
      return;
    }
    const anchor =
      rect && Number.isFinite(rect.x) && Number.isFinite(rect.y)
        ? {
            x: Math.round(rect.x),
            y: Math.round(rect.y),
            height: Number.isFinite(rect.height) ? Math.round(rect.height) : 0,
          }
        : null;
    const safeLocale = validLocale(locale);
    void ctx.openPicker(anchor, safeLocale);
  });

  ipcMain.handle(CHANNELS.spaceLabel, (event) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return "";
    return ctx.labelFor(key);
  });

  // A Space page asks for a native notification about its own Space. The
  // payload carries a name and what happened, never work content; the page
  // already applied the User's mutes.
  ipcMain.handle(CHANNELS.spaceNotify, (event, payload) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return;
    if (typeof Notification !== "function" || !Notification.isSupported()) return;
    const parsed = notificationFrom(payload);
    if (parsed === null || !allowNotification(notifiedAt, key, Date.now())) return;
    const { title, body, chat, message } = parsed;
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
    notification.on("click", () => {
      forget();
      ctx.showMainWindow();
      const entry = ctx.spaces.get(key);
      if (entry === undefined || entry === null) return;
      void ctx.showSpace(key).catch((error) => ctx.logLoadError("cannot open that Space", key, error));
      if (!entry.view.webContents.isDestroyed()) {
        entry.view.webContents.send(CHANNELS.notificationOpen, { chat, message });
      }
    });
    // Constructing a Notification only prepares it; the operating system shows
    // nothing until this call.
    notification.show();
  });

  // One-click pairing never takes a URL: the Space is the sender's own view.
  // The native dialog inside `connectLocalComputer` is the consent gate, so no
  // renderer can pair this machine without one. Only the one-use code crosses
  // back; the token and polling secret stay in the main process.
  ipcMain.handle(CHANNELS.localComputerConnect, async (event) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return { ok: false, message: "this page is not a Space" };
    return ctx.connectLocalComputer(key);
  });

  // Only the Local Space page retries its own Local Computer: that Space pairs
  // this machine with the ticket its page session buys, not with a code. The
  // shell reads the origin and the session cookie itself, so the renderer
  // names neither and never sees the cookie.
  ipcMain.handle(CHANNELS.localComputerRetry, async (event) => {
    if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) {
      return { ok: false, message: "This page is not the Local Space." };
    }
    const origin = ctx.localOrigin;
    if (typeof origin !== "string" || origin === "") {
      return { ok: false, message: "The Local Space is not running on this computer." };
    }
    let cookieName;
    let cookies;
    try {
      cookieName = ctx.sessionCookieName(origin);
      cookies = await session.defaultSession.cookies.get({ url: origin });
    } catch (error) {
      ctx.log("the Local Space session could not be read:", error?.message || String(error));
      return { ok: false, message: "This computer could not read the Local Space session." };
    }
    const cookie = cookies.find((item) => item.name === cookieName && item.value);
    if (!cookie) return { ok: false, message: "Sign in to the Local Space first." };
    // The lookups above cross an await: the view can leave the Local Space and
    // the shell can follow a new origin while the request is in flight.
    if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY || ctx.localOrigin !== origin) {
      return { ok: false, message: "This page is no longer the Local Space." };
    }
    return ctx.retryLocalComputer(origin, cookie);
  });

  // The Local Space page asks whether this machine's own Computer is paired AND
  // online: a pairing record on disk is not connectivity. Only that page may
  // ask, and the answer never carries the token or the Computer id.
  ipcMain.handle(CHANNELS.localComputerStatus, (event) => {
    if (ctx.keyOf(event.sender) !== selection.LOCAL_KEY) return null;
    return ctx.localComputerStatusForPage();
  });

  // Only a saved Space view may learn which paired Computer is this machine,
  // and only when the pairing names that same Space. The id lets its page avoid
  // mirroring the screen back to itself; the credential stays in the main process.
  ipcMain.handle(CHANNELS.localComputerId, (event, candidateId) => {
    const key = ctx.keyOf(event.sender);
    if (key === null) return null;
    const spaceUrl = ctx.spaceOriginFor(key);
    if (spaceUrl === null) return null;
    for (const file of [ctx.computerConfigFile(), ctx.cliComputerConfigFile()]) {
      const id = file && localComputerId(ctx.binaryPath(), file, spaceUrl);
      if (id && (candidateId === undefined || candidateId === id)) return id;
    }
    return null;
  });

  // A Space page's native folder picker. Only the Local Space and a Space
  // paired to this machine open the dialog; every other page gets `null`
  // without one appearing. The page never names a starting folder.
  let folderPickerOpen = false;
  ipcMain.handle(CHANNELS.pickLocalFolder, async (event) => {
    const key = ctx.keyOf(event.sender);
    if (key === null || !mayOpenFolderPickerNow(event, key)) return null;
    // One native dialog at a time: a second request while the first is open
    // answers null instead of stacking dialogs over the same window.
    if (folderPickerOpen) return null;
    folderPickerOpen = true;
    try {
      const options = { properties: ["openDirectory"] };
      const result = ctx.mainWindow
        ? await dialog.showOpenDialog(ctx.mainWindow, options)
        : await dialog.showOpenDialog(options);
      if (result.canceled) return null;
      // The window may switch Spaces, the page may navigate to another origin,
      // and the Native dialog itself takes time: return a path only when the
      // same sender still holds its authorization.
      if (!mayOpenFolderPickerNow(event, key)) return null;
      return result.filePaths?.[0] ?? null;
    } catch (error) {
      ctx.log("the folder picker could not open:", error?.message || String(error));
      return null;
    } finally {
      folderPickerOpen = false;
    }
  });

  // The Local Space's first-run onboarding state belongs to this desktop
  // profile and that page alone. No other Space or trusted page learns it.
  ipcMain.handle(CHANNELS.localOnboardingPending, (event) => {
    if (!isLocalSpacePageSender(event)) return false;
    return localOnboardingPending();
  });

  ipcMain.handle(CHANNELS.localOnboardingComplete, (event) => {
    if (!isLocalSpacePageSender(event)) return { ok: false };
    try {
      completeLocalOnboarding();
      return { ok: true };
    } catch (error) {
      ctx.log("the Local Space onboarding could not be saved:", error?.message || String(error));
      return { ok: false };
    }
  });

  // The shell update never crosses into a Space or deployment-root page.
  ipcMain.handle(CHANNELS.updaterState, (event) => {
    if (!ctx.isUpdaterSender(event)) return null;
    return ctx.desktopUpdater?.getState() ?? null;
  });

  ipcMain.handle(CHANNELS.updaterCheck, async (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.check({ manual: true });
  });

  ipcMain.handle(CHANNELS.updaterDownload, async (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.download();
  });

  ipcMain.handle(CHANNELS.updaterSetReceiveBeta, (event, enabled) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.setReceiveBeta(enabled === true);
  });

  ipcMain.handle(CHANNELS.updaterInstall, async (event, options) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.install({ confirmed: options?.confirmed === true });
  });

  ipcMain.handle(CHANNELS.updaterDismiss, (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    return ctx.desktopUpdater.dismiss();
  });

  ipcMain.handle(CHANNELS.updaterReleaseNotes, async (event) => {
    if (!ctx.isUpdaterSender(event) || !ctx.desktopUpdater) return { ok: false };
    try {
      return await ctx.desktopUpdater.openReleaseNotes();
    } catch (error) {
      return { ok: false, message: error?.message || String(error) };
    }
  });
}

// ------------------------------------------------------------------ lifecycle ---

/** What the updater must stop and what its consent dialog may warn about. */

  return { isTrustedPage, isTrustedUiSender, isUpdaterSender, keyOf, pickerRoot, registerIpc, rootForSender };
};
