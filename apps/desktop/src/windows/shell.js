// The desktop window itself: creation, show/hide, launcher and root
// navigation entry points, title, badge, and tray attention.

const { CHANNELS } = require("../ipc-channels");
const { messages: desktopMessages } = require("../i18n");
const { formatSpaceTitle } = require("../title");
const { DARK_WINDOW_GROUND, LIGHT_WINDOW_GROUND, launcherPageUrl } = require("./policies");

/**
 * @param {import("../shell-context").ShellDeps & {
 *   state: import("./state").WindowState,
 *   permissions: import("./permissions").WindowPermissions,
 *   api: Record<string, any>,
 * }} deps
 */
function createWindowShell({ ctx, electron, lib, state, permissions, api }) {
  const { BrowserWindow, Notification, app, nativeTheme } = electron;
  const { hidesOnClose, path, process } = lib;

  /** @param {{ show?: boolean }} [options] */
  function createWindow(options = {}) {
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
      show: options.show !== false,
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
        preload: path.join(__dirname, "..", "preload.js"),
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
    // Windows and Linux deliver mouse and trackpad back/forward commands here;
    // macOS delivers a horizontal three-finger swipe. Both use the same guarded
    // Space history helper as the menu shortcuts.
    window.on("app-command", (event, command) => {
      if (command === "browser-backward") {
        if (api.goBack?.()) event.preventDefault?.();
      } else if (command === "browser-forward") {
        if (api.goForward?.()) event.preventDefault?.();
      }
    });
    window.on("swipe", (_event, direction) => {
      if (direction === "left") api.goForward?.();
      else if (direction === "right") api.goBack?.();
    });
    // macOS Hide (Cmd+H) and app-level hides reach the window here rather than
    // through the close path, so dictation still stops and releases the mic.
    window.on("hide", api.notifyWindowHidden);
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
        api.notifyWindowHidden();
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
    permissions.installPermissionHandlers();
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
        state.activateLauncher();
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

  /** @param {{ recovery?: boolean }} [options] */
  function showLauncher(options = {}) {
    if (!ctx.mainWindow) throw new Error("the desktop window is not open");
    let launcher = ctx.liveView(ctx.launcherView);
    if (!launcher) {
      launcher = ctx.createView(ctx.LAUNCHER_URL);
      state.setLauncherView(launcher);
    }
    state.activateLauncher();
    api.clearLoadError();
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
      state.setLauncherView(launcher);
    }
    const returnKey =
      !ctx.rootActive && ctx.activeKey !== null && ctx.activeKey !== ctx.LAUNCHER_KEY
        ? ctx.activeKey
        : null;
    state.activateLauncher();
    api.clearLoadError();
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
    return state.clearActiveKey(key);
  }

  /**
   * Forgets the Space the root view returns to when that Space is gone.
   * @param {string} key
   */
  function clearRootReturnKey(key) {
    state.clearRootReturnKey(key);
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

  /** Safely updates the OS dock/taskbar badge count with total waiting requests. */
  /** @param {number} total */
  function updateBadgeCount(total) {
    if (typeof app.setBadgeCount !== "function") return;
    try {
      app.setBadgeCount(Math.max(0, Math.floor(total)));
    } catch {
      // Desktop environments without badge support must not break attention updates.
    }
  }

  /** Tells the active Space how many T1 requests wait in the others, and updates the OS badge. */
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
    if (!entry?.view || !ctx.mainWindow) return;
    // The label rides along: a User who renames the Space on screen sees the chip
    // and the window title change without the page reloading.
    entry.view.webContents.send(CHANNELS.spaceAttention, {
      waiting: otherWaiting,
      label: ctx.labelFor(activeKey),
    });
  }

  return {
    applyWindowTitle,
    clearActiveSpace,
    clearRootReturnKey,
    createWindow,
    pushAttention,
    showLauncher,
    showLocalRecovery,
    showMainWindow,
    showRemoteAccessSettings,
  };
}

module.exports = { createWindowShell };
