// Desktop companion shell: the optional floating Bot orb, unified Quick Ask
// composer bar, and single configurable global shortcut.
//
// Like tray.js and menu.js, pure rules (clamping, shortcut status, snapshot
// sanitization, and orb context-menu templates) stay Electron-free so unit
// tests verify them directly without spawning GUI windows.

const { CHANNELS } = require("./ipc-channels");
const { messages: desktopMessages } = require("./i18n");
const { createSleepBlocker } = require("./power");
const { createPointAndChatController } = require("./point-and-chat");
const {
  BAR_MAX_HEIGHT,
  BAR_MIN_HEIGHT,
  BAR_OPEN_BLUR_GUARD_MS,
  BAR_WIDTH,
  ORB_WINDOW_SIZE,
  buildOrbContextMenuTemplate,
  clampOrbPosition,
  companionSupported,
  computeBarBounds,
  defaultOrbPosition,
  resolveSelectedBotId,
  sanitizeCompanionSnapshot,
} = require("./companion/policies");
const { createCompanionActionHandler } = require("./companion/actions");

/** @typedef {import("./companion/policies").CompanionVoiceFields} CompanionVoiceFields */
/** @typedef {import("./companion/policies").CompanionVoiceCard} CompanionVoiceCard */

/**
 * The shell's desktop companion domain module.
 *
 * @param {import("./shell-context").ShellDeps} deps
 */
function createCompanionShell({ ctx, electron, lib }) {
  const { BrowserWindow, Menu, globalShortcut, screen } = electron;
  const { path, process, selection, URL } = lib;

  /** @type {import("electron").BrowserWindow | null} */
  let orbWindow = null;
  let orbLoaded = false;
  /** @type {import("electron").BrowserWindow | null} */
  let barWindow = null;
  /** @type {string | null} */
  let registeredShortcut = null;
  /** @type {"conflict" | null} */
  let shortcutError = null;
  /** @type {Map<string, ReturnType<typeof sanitizeCompanionSnapshot>>} */
  const snapshots = new Map();
  let barHeight = BAR_MIN_HEIGHT;
  let barVisible = false;
  let barDrafting = false;
  let barDictating = false;
  /** Increments when a call starts so the Bar retires in-bar dictation at once. */
  let barDictationCancelSeq = 0;
  let barPinned = false;
  let barDodging = false;
  /** @type {{ x: number, y: number } | null} */
  let preferredBarPosition = null;
  /** @type {{ offsetX: number, offsetY: number } | null} */
  let barDragGrab = null;
  let barDragMoved = false;
  /** @type {{ offsetX: number, offsetY: number } | null} */
  let orbDragGrab = null;
  let barOpening = false;
  /** @type {string | null} */
  let dismissedReplyRequestId = null;
  let lastBlurDismissAt = -Infinity;
  let lastBarOpenAt = -Infinity;
  /** @type {{ spaceKey: string, requestId: string, priorReplyRequestId: string | null, timer: ReturnType<typeof setTimeout> | null } | null} */
  let barSubmitting = null;
  let displayListenersInstalled = false;
  // A live voice call keeps the machine awake. This holder is deliberately
  // separate from Remote Access's ctx.sleepBlocker so either ending never
  // releases the other, and snapshots can apply the same state repeatedly.
  const voiceSleepBlocker = createSleepBlocker({
    powerSaveBlocker: electron.powerSaveBlocker,
    label: "Voice call",
    log: (message) => ctx.log?.(message),
  });
  ctx.voiceSleepBlocker = voiceSleepBlocker;
  /** Spaces whose hidden view this shell keeps unthrottled for a live call. */
  const voiceKeepAliveSpaces = new Set();
  /** The one Space the shell treats as holding the live voice call. */
  /** @type {string | null} */
  let voiceOwnerKey = null;

  function clearBarSubmitting() {
    if (barSubmitting === null) return false;
    if (barSubmitting.timer !== null) {
      clearTimeout(barSubmitting.timer);
    }
    barSubmitting = null;
    return true;
  }

  /** @param {boolean} active */
  function setBarDodging(active) {
    const next = active === true;
    if (barDodging === next) return;
    barDodging = next;
    if (barWindow && !barWindow.isDestroyed?.()) {
      barWindow.setOpacity?.(next ? 0.18 : 1);
      barWindow.setIgnoreMouseEvents?.(next);
      if (!next && barWindow.isVisible?.()) {
        if (typeof barWindow.setAlwaysOnTop === "function") {
          barWindow.setAlwaysOnTop(true, "pop-up-menu");
        }
        barWindow.moveTop?.();
      }
    }
  }

  /** @param {ReturnType<typeof sanitizeCompanionSnapshot>} snapshot */
  function visibleReplyFor(snapshot) {
    const reply = snapshot.reply;
    if (!reply || reply.status === "idle") return null;
    if (
      dismissedReplyRequestId !== null &&
      (reply.requestId ?? "__dismissed__") === dismissedReplyRequestId
    ) {
      return null;
    }
    return reply;
  }

  function activeSnapshot() {
    const key = activeSpaceKey();
    return (
      (key ? snapshots.get(key) : null) ?? {
        signedIn: false,
        bots: [],
        reply: null,
        history: [],
        dictation: null,
        voice: null,
      }
    );
  }

  function hasActiveContextOrWork() {
    const snapshot = activeSnapshot();
    return (
      barDrafting ||
      barDictating ||
      snapshot.dictation?.status === "transcribing" ||
      barSubmitting !== null ||
      picker.stateView().contexts.length > 0 ||
      picker.isCapturing() ||
      visibleReplyFor(snapshot) !== null
    );
  }

  function shouldAutoDismissOnBlur() {
    // A live call keeps its mute and hang-up controls reachable when the user
    // clicks another window; an explicit close still hides the Bar.
    return (
      !barPinned &&
      !picker.isActive() &&
      !activeVoiceCallState().active &&
      !hasActiveContextOrWork()
    );
  }

  const picker = createPointAndChatController({
    ctx,
    electron,
    lib,
    isSupported,
    isEnabled,
    companionPageUrl,
    lockCompanionNavigation,
    onStateChange: () => {
      if (barDodging && !picker.isActive()) setBarDodging(false);
      broadcastCompanionState();
    },
    onBeforeBarTop: () => {
      if (!barDodging && barWindow && !barWindow.isDestroyed?.() && barWindow.isVisible?.()) {
        if (typeof barWindow.setAlwaysOnTop === "function") {
          barWindow.setAlwaysOnTop(true, "pop-up-menu");
        }
        barWindow.moveTop?.();
      }
    },
  });

  function isSupported() {
    return companionSupported(process.platform, process.env.NEHA_DESKTOP_CAPTURE);
  }

  function companionConfig() {
    return selection.readCompanion(ctx.model?.companion);
  }

  function isEnabled() {
    return isSupported() && companionConfig().enabled === true;
  }

  function effectiveShortcut() {
    const config = companionConfig();
    if (config.shortcut === "") return "";
    return config.shortcut ?? selection.defaultCompanionShortcut(process.platform);
  }

  function companionSettingsView() {
    const config = companionConfig();
    const defaultShortcut = selection.defaultCompanionShortcut(process.platform);
    const activeShortcut = effectiveShortcut();
    const enabled = isEnabled();
    return {
      supported: isSupported(),
      enabled,
      orbVisible: config.orbVisible,
      shortcut: config.shortcut,
      defaultShortcut,
      effectiveShortcut: activeShortcut,
      shortcutRegistered: enabled && activeShortcut !== "" && registeredShortcut === activeShortcut,
      shortcutError: enabled ? shortcutError : null,
    };
  }

  function activeSpaceKey() {
    if (ctx.activeKey && ctx.activeKey !== ctx.LAUNCHER_KEY && ctx.spaces.has(ctx.activeKey)) {
      return ctx.activeKey;
    }
    const last = ctx.model?.last;
    if (typeof last === "string" && ctx.spaces.has(last)) return last;
    const first = ctx.spaces.keys().next();
    return first.done ? null : first.value;
  }

  let lastTrayVoiceCallKey = "";

  /**
   * Picks the single live voice conversation to surface in the tray, the
   * Companion Bar, and mute/hang-up routing. The most recently started call
   * owns the microphone; preempted Spaces are stopped immediately.
   * @returns {{ active: boolean, spaceKey: string | null, spaceLabel: string, botId: string | null, botName: string | null, phase: string, muted: boolean }}
   */
  function activeVoiceCallState() {
    const key = liveVoiceSpaceKeys()[0] ?? null;
    if (key === null) {
      return {
        active: false,
        spaceKey: null,
        spaceLabel: "",
        botId: null,
        botName: null,
        phase: "idle",
        muted: false,
      };
    }
    const snapshot = snapshots.get(key);
    const voice = snapshot?.voice ?? null;
    const bot =
      voice?.botId && snapshot
        ? (snapshot.bots.find((entry) => entry.id === voice.botId) ?? null)
        : null;
    return {
      active: true,
      spaceKey: key,
      spaceLabel: ctx.labelFor(key),
      botId: voice?.botId ?? null,
      botName: bot?.name ?? null,
      phase: voice?.phase ?? "idle",
      muted: voice?.muted === true,
    };
  }

  /** Keeps the tray's call indicator in step with the aggregate snapshot. */
  function syncTrayVoiceCall() {
    const tray = ctx.tray;
    if (!tray) return;
    const call = activeVoiceCallState();
    const key = call.active ? `${call.spaceKey ?? ""}\u0000${call.botName ?? ""}` : "";
    if (key === lastTrayVoiceCallKey) return;
    lastTrayVoiceCallKey = key;
    tray.update({ voiceCall: call.active ? { active: true, botName: call.botName } : null });
  }

  /**
   * The Space whose live view is running the shell's single active voice
   * call. A preempted Space is excluded as soon as stopVoice is dispatched.
   * @returns {string[]}
   */
  function liveVoiceSpaceKeys() {
    if (voiceOwnerKey === null) return [];
    const entry = ctx.spaces.get(voiceOwnerKey);
    if (!entry?.view || entry.view.webContents?.isDestroyed?.()) return [];
    const snapshot = snapshots.get(voiceOwnerKey);
    if (snapshot?.voice?.active !== true) return [];
    return [voiceOwnerKey];
  }

  /**
   * @param {string} spaceKey
   * @param {boolean} active
   */
  function notifySpaceVoiceActive(spaceKey, active) {
    ctx.setSpaceVoiceActive?.(spaceKey, active);
  }

  /**
   * Applies the aggregate call state to the shell: a Space view holding a
   * live call stops being background-throttled, and one sleep blocker covers
   * every live call. Sign-out, destroyed views, and repeated snapshots are
   * idempotent.
   */
  function syncVoiceKeepAlive() {
    const activeKeys = new Set(liveVoiceSpaceKeys());
    for (const key of [...voiceKeepAliveSpaces]) {
      if (activeKeys.has(key)) continue;
      voiceKeepAliveSpaces.delete(key);
      notifySpaceVoiceActive(key, false);
    }
    for (const key of activeKeys) {
      if (voiceKeepAliveSpaces.has(key)) continue;
      voiceKeepAliveSpaces.add(key);
      notifySpaceVoiceActive(key, true);
    }
    voiceSleepBlocker.applyActive(activeKeys.size > 0);
  }

  /** Releases every call keep-alive this shell holds (call end and shutdown). */
  function releaseVoiceKeepAlive() {
    for (const key of [...voiceKeepAliveSpaces]) {
      voiceKeepAliveSpaces.delete(key);
      notifySpaceVoiceActive(key, false);
    }
    voiceSleepBlocker.release();
  }

  function companionStateView() {
    const key = activeSpaceKey();
    if (barSubmitting !== null && barSubmitting.spaceKey !== key) {
      clearBarSubmitting();
    }
    const snapshot = (key ? snapshots.get(key) : null) ?? {
      signedIn: false,
      bots: [],
      reply: null,
      history: [],
      dictation: null,
      voice: null,
    };
    const config = companionConfig();
    const savedBotId = key ? config.lastBotBySpace[key] : null;
    const activeBotId = resolveSelectedBotId(snapshot.bots, savedBotId);
    const savedSpaces = selection.spaceEntries(ctx.model ?? selection.emptyModel(), {
      activeKey: key,
      localLabel: desktopMessages(ctx.effectiveLocale()).menuThisComputer,
    });
    const call = activeVoiceCallState();
    /** @type {CompanionVoiceFields | CompanionVoiceCard | null} */
    let voice = snapshot.voice;
    if (call.active) {
      // Keep the call that owns the microphone visible from every Space: the
      // card carries its Space name and keeps this Space's voice capabilities.
      voice = {
        active: true,
        botId: call.botId,
        phase: call.phase,
        muted: call.muted,
        canVoice: snapshot.voice?.canVoice === true,
        canDictate: snapshot.voice?.canDictate === true,
        botName: call.botName,
        spaceKey: call.spaceKey,
        spaceLabel: call.spaceLabel,
      };
    } else if (voice?.active === true) {
      // A preempted Space may report its old active snapshot briefly after the
      // shell stopped it; never resurface it as the live call.
      voice = { ...voice, active: false, phase: "idle" };
    }
    return {
      activeSpaceKey: key,
      spaceLabel: key ? ctx.labelFor(key) : "",
      multiSpace: savedSpaces.length > 1,
      spaces: savedSpaces.map((entry) => ({
        key: entry.key,
        label: entry.label,
        active: entry.key === key,
      })),
      signedIn: snapshot.signedIn,
      bots: snapshot.bots,
      activeBotId,
      barVisible,
      barDrafting,
      barSubmitting: barSubmitting !== null,
      barDictationCancelSeq,
      barPinned,
      reply: visibleReplyFor(snapshot),
      history: (snapshot.history ?? []).filter((turn) => turn.botId === activeBotId),
      dictation: snapshot.dictation ?? null,
      voice,
      ...picker.stateView(),
      settings: companionSettingsView(),
      platform: process.platform,
      locale: ctx.effectiveLocale(),
    };
  }

  /** @param {unknown} sender */
  function isCompanionBarPage(sender) {
    return Boolean(barWindow && !barWindow.isDestroyed?.() && barWindow.webContents === sender);
  }

  /** @param {unknown} sender
   * @returns {"bar" | "orb" | "picker" | null} */
  function companionWindowRole(sender) {
    if (orbWindow && !orbWindow.isDestroyed?.() && orbWindow.webContents === sender) return "orb";
    if (isCompanionBarPage(sender)) return "bar";
    return picker.isOverlaySender(sender) ? "picker" : null;
  }

  function broadcastCompanionState() {
    const payload = companionStateView();
    for (const win of [orbWindow, barWindow]) {
      if (!win || win.isDestroyed?.()) continue;
      if (!win.webContents || win.webContents.isDestroyed?.()) continue;
      if (typeof win.webContents.send !== "function") continue;
      win.webContents.send(CHANNELS.companionChanged, payload);
    }
    for (const wc of picker.overlayWebContents()) {
      if (typeof wc.send === "function") {
        wc.send(CHANNELS.companionChanged, payload);
      }
    }
    syncTrayVoiceCall();
  }

  /** @param {unknown} payload */
  function broadcastCompanionPreferences(payload) {
    for (const win of [orbWindow, barWindow]) {
      if (!win || win.isDestroyed?.()) continue;
      if (!win.webContents || win.webContents.isDestroyed?.()) continue;
      if (typeof win.webContents.send !== "function") continue;
      win.webContents.send(CHANNELS.preferencesChanged, payload);
    }
    for (const wc of picker.overlayWebContents()) {
      if (typeof wc.send === "function") {
        wc.send(CHANNELS.preferencesChanged, payload);
      }
    }
  }

  /** @param {string} spaceKey */
  function forgetCompanionSnapshot(spaceKey) {
    if (typeof spaceKey !== "string" || spaceKey === "") return;
    const removed = snapshots.delete(spaceKey);
    if (voiceOwnerKey === spaceKey) voiceOwnerKey = null;
    const cleared = barSubmitting?.spaceKey === spaceKey ? clearBarSubmitting() : false;
    if (removed || cleared) {
      broadcastCompanionState();
    }
    syncTrayVoiceCall();
    syncVoiceKeepAlive();
  }

  /**
   * Locks a companion window to its single bundled `neha://ui/<fileName>`
   * document and denies all popups, redirects, and drop-to-navigate attempts.
   * @param {import("electron").BrowserWindow} win
   * @param {string} fileName
   */
  function lockCompanionNavigation(win, fileName) {
    const wc = win.webContents;
    if (!wc) return;
    const expectedPath = `/${fileName}`;
    /** @param {unknown} targetUrl */
    const allowedUrl = (targetUrl) => {
      if (typeof targetUrl !== "string") return false;
      try {
        const parsed = new URL(targetUrl);
        return (
          parsed.protocol === `${ctx.UI_SCHEME}:` &&
          parsed.hostname === "ui" &&
          parsed.pathname === expectedPath
        );
      } catch {
        return false;
      }
    };
    if (typeof wc.setWindowOpenHandler === "function") {
      wc.setWindowOpenHandler(() => ({ action: "deny" }));
    }
    if (typeof wc.on === "function") {
      wc.on("will-navigate", (event, url) => {
        if (!allowedUrl(url)) event.preventDefault();
      });
      wc.on("will-redirect", (event, url) => {
        if (!allowedUrl(url)) event.preventDefault();
      });
    }
  }

  function broadcastCompanionSettings() {
    const payload = companionSettingsView();
    const views = [
      ctx.launcherView,
      ctx.pickerView,
      ...[...ctx.spaces.values()].map((entry) => entry.view),
    ];
    for (const view of views) {
      if (!view || view.webContents?.isDestroyed?.()) continue;
      view.webContents.send(CHANNELS.companionSettingsChanged, payload);
    }
    broadcastCompanionState();
  }

  function primaryWorkArea() {
    if (screen && typeof screen.getPrimaryDisplay === "function") {
      return screen.getPrimaryDisplay().workArea;
    }
    return { x: 0, y: 0, width: 1440, height: 900 };
  }

  function cursorWorkArea() {
    if (screen && typeof screen.getCursorScreenPoint === "function") {
      return displayWorkAreaFor(screen.getCursorScreenPoint());
    }
    return primaryWorkArea();
  }

  /** @param {{ x: number, y: number } | null | undefined} point */
  function displayWorkAreaFor(point) {
    if (point && screen && typeof screen.getDisplayNearestPoint === "function") {
      try {
        return screen.getDisplayNearestPoint(point)?.workArea ?? primaryWorkArea();
      } catch {
        return primaryWorkArea();
      }
    }
    return primaryWorkArea();
  }

  /**
   * Re-clamps the floating Orb and Bar onto the surviving displays and rebuilds
   * an active Picker session whose overlays captured the old geometry.
   */
  function handleDisplayChange() {
    if (orbWindow && !orbWindow.isDestroyed?.()) {
      const current = orbWindow.getBounds?.();
      if (current) {
        const next = clampOrbPosition(current, displayWorkAreaFor(current), {
          size: ORB_WINDOW_SIZE,
        });
        if (next.x !== current.x || next.y !== current.y) {
          orbWindow.setBounds({
            x: next.x,
            y: next.y,
            width: ORB_WINDOW_SIZE,
            height: ORB_WINDOW_SIZE,
          });
        }
      }
    }
    if (barWindow && !barWindow.isDestroyed?.()) {
      const current = barWindow.getBounds?.();
      if (current) {
        const workArea = displayWorkAreaFor(preferredBarPosition ?? current);
        const next = computeBarBounds({
          workArea,
          barWidth: current.width,
          barHeight: current.height,
          preferred: preferredBarPosition,
        });
        if (
          next.x !== current.x ||
          next.y !== current.y ||
          next.width !== current.width ||
          next.height !== current.height
        ) {
          barWindow.setBounds(next);
        }
        if (preferredBarPosition !== null) {
          preferredBarPosition = { x: next.x, y: next.y };
        }
      }
    }
    if (picker.isActive()) {
      picker.stop({ keepContexts: true });
      picker.start();
    }
  }

  function installDisplayListeners() {
    if (displayListenersInstalled || typeof screen?.on !== "function") return;
    displayListenersInstalled = true;
    screen.on("display-removed", handleDisplayChange);
    screen.on("display-metrics-changed", handleDisplayChange);
  }

  function removeDisplayListeners() {
    if (!displayListenersInstalled) return;
    displayListenersInstalled = false;
    if (typeof screen?.removeListener !== "function") return;
    screen.removeListener("display-removed", handleDisplayChange);
    screen.removeListener("display-metrics-changed", handleDisplayChange);
  }

  /**
   * @param {string} fileName
   * @param {Record<string, string>} [extraParams]
   */
  function companionPageUrl(fileName, extraParams) {
    const url = new URL(`${ctx.UI_SCHEME}://ui/${fileName}`);
    url.searchParams.set("locale", ctx.effectiveLocale());
    if (extraParams) {
      for (const [key, value] of Object.entries(extraParams)) {
        url.searchParams.set(key, value);
      }
    }
    return url.toString();
  }

  function ensureOrbWindow() {
    if (!isEnabled() || typeof BrowserWindow !== "function") return null;
    if (orbWindow && !orbWindow.isDestroyed()) return orbWindow;
    const savedPos = companionConfig().orbPosition;
    const workArea = displayWorkAreaFor(savedPos);
    const pos = clampOrbPosition(savedPos, workArea, { size: ORB_WINDOW_SIZE });
    const isMac = process.platform === "darwin";
    const isWin = process.platform === "win32";
    const win = new BrowserWindow({
      x: pos.x,
      y: pos.y,
      width: ORB_WINDOW_SIZE,
      height: ORB_WINDOW_SIZE,
      frame: false,
      transparent: true,
      hasShadow: false,
      resizable: false,
      maximizable: false,
      minimizable: false,
      fullscreenable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
      // On Windows, `focusable: false` (WS_EX_NOACTIVATE) breaks left-mouse
      // click/drag delivery on transparent frameless windows and blocks
      // foreground handoff to Quick Ask. Keep the Windows orb focusable with
      // `type: "toolbar"` (WS_EX_TOOLWINDOW, hidden from taskbar and Alt+Tab)
      // and reveal it via `showInactive()`; on macOS keep non-activating
      // floating behavior with `acceptFirstMouse: true`.
      focusable: !isMac,
      ...(isWin ? { type: "toolbar" } : {}),
      ...(isMac ? { acceptFirstMouse: true } : {}),
      show: false,
      webPreferences: {
        preload: path.join(__dirname, "preload.js"),
        additionalArguments: ["--neha-companion"],
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
        backgroundThrottling: false,
      },
    });
    if (typeof win.setAlwaysOnTop === "function") {
      win.setAlwaysOnTop(true, "floating");
    }
    if (typeof win.setVisibleOnAllWorkspaces === "function") {
      win.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true });
    }
    if (typeof win.setContentProtection === "function") {
      win.setContentProtection(true);
    }
    lockCompanionNavigation(win, "companion-orb.html");
    if (typeof win.on === "function") {
      win.on("closed", () => {
        teardownOrbWindow(win);
      });
    }
    if (typeof win.webContents?.on === "function") {
      win.webContents.on("did-finish-load", () => {
        if (orbWindow === win) orbLoaded = true;
        broadcastCompanionState();
        if (isEnabled() && companionConfig().orbVisible && !ctx.quitting && !win.isDestroyed?.()) {
          if (typeof win.showInactive === "function") win.showInactive();
          else if (typeof win.show === "function") win.show();
        }
      });
      win.webContents.on("render-process-gone", () => {
        teardownOrbWindow(win, { destroy: true });
      });
    }
    orbWindow = win;
    orbLoaded = false;
    if (typeof win.loadURL === "function") {
      void win.loadURL(companionPageUrl("companion-orb.html")).catch((error) => {
        ctx.log("cannot load desktop companion orb:", error?.message || String(error));
      });
    }
    return win;
  }

  function ensureBarWindow() {
    if (!isEnabled() || typeof BrowserWindow !== "function") return null;
    if (barWindow && !barWindow.isDestroyed()) return barWindow;
    if (preferredBarPosition === null) {
      preferredBarPosition = companionConfig().barPosition;
    }
    const workArea = preferredBarPosition
      ? displayWorkAreaFor(preferredBarPosition)
      : cursorWorkArea();
    const bounds = computeBarBounds({
      workArea,
      barHeight,
      preferred: preferredBarPosition,
    });
    const win = new BrowserWindow({
      x: bounds.x,
      y: bounds.y,
      width: bounds.width,
      height: bounds.height,
      frame: false,
      transparent: true,
      hasShadow: false,
      resizable: false,
      maximizable: false,
      minimizable: false,
      fullscreenable: false,
      skipTaskbar: true,
      alwaysOnTop: true,
      show: false,
      webPreferences: {
        preload: path.join(__dirname, "preload.js"),
        additionalArguments: ["--neha-companion"],
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
        backgroundThrottling: false,
      },
    });
    if (typeof win.setAlwaysOnTop === "function") {
      win.setAlwaysOnTop(true, "pop-up-menu");
    }
    if (typeof win.setVisibleOnAllWorkspaces === "function") {
      win.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true });
    }
    if (typeof win.setContentProtection === "function") {
      win.setContentProtection(true);
    }
    lockCompanionNavigation(win, "companion-bar.html");
    if (typeof win.on === "function") {
      win.on("close", (event) => {
        if (!ctx.quitting && barWindow === win) {
          event.preventDefault();
          closeCompanionBar();
        }
      });
      win.on("blur", () => {
        // Dismiss calmly on click outside only when unpinned and idle so active
        // replies, captured chips, or Pinned workflows never vanish mid-task.
        const openBlurGuarded =
          barOpening ||
          (process.platform === "win32" && Date.now() - lastBarOpenAt < BAR_OPEN_BLUR_GUARD_MS);
        if (
          !openBlurGuarded &&
          barWindow === win &&
          !win.isDestroyed() &&
          win.isVisible() &&
          shouldAutoDismissOnBlur()
        ) {
          closeCompanionBar({ fromBlur: true });
        }
      });
      win.on("hide", () => {
        if (barWindow === win && (barVisible || barDictating)) {
          const wasDictating = barDictating;
          barVisible = false;
          barDictating = false;
          const cleared = clearActiveSnapshotEphemera({ clearHistory: false });
          if (wasDictating || cleared) {
            dispatchToActiveSpace({ type: "cancelDictation" });
          }
          broadcastCompanionState();
        }
      });
      win.on("closed", () => {
        teardownBarWindow(win);
      });
    }
    if (typeof win.webContents?.on === "function") {
      win.webContents.on("did-finish-load", () => {
        broadcastCompanionState();
      });
      win.webContents.on("render-process-gone", () => {
        teardownBarWindow(win, { destroy: true });
      });
    }
    barWindow = win;
    if (typeof win.loadURL === "function") {
      void win.loadURL(companionPageUrl("companion-bar.html")).catch((error) => {
        ctx.log("cannot load desktop companion bar:", error?.message || String(error));
      });
    }
    return win;
  }

  function syncGlobalShortcut() {
    if (!isSupported() || !globalShortcut) return;
    if (!isEnabled()) {
      if (registeredShortcut) {
        try {
          globalShortcut.unregister(registeredShortcut);
        } catch {
          // Unregistering an already-released accelerator is harmless.
        }
        registeredShortcut = null;
      }
      shortcutError = null;
      return;
    }
    const desired = effectiveShortcut();
    if (registeredShortcut && registeredShortcut !== desired) {
      try {
        globalShortcut.unregister(registeredShortcut);
      } catch {
        // Unregistering an already-released accelerator is harmless.
      }
      registeredShortcut = null;
    }
    if (desired === "") {
      shortcutError = null;
      return;
    }
    if (registeredShortcut === desired) {
      shortcutError = null;
      return;
    }
    try {
      const ok = globalShortcut.register(desired, () => {
        toggleCompanionBar();
      });
      if (ok) {
        registeredShortcut = desired;
        shortcutError = null;
      } else {
        registeredShortcut = null;
        shortcutError = "conflict";
        ctx.log("desktop companion shortcut is already in use:", desired);
      }
    } catch (error) {
      registeredShortcut = null;
      shortcutError = "conflict";
      ctx.log(
        "cannot register desktop companion shortcut:",
        /** @type {{ message?: string }} */ (error)?.message || String(error),
      );
    }
  }

  function syncCompanionOrb() {
    if (!isSupported()) return;
    const visible = isEnabled() && companionConfig().orbVisible === true && !ctx.quitting;
    if (visible) {
      const win = ensureOrbWindow();
      // Wait for did-finish-load on first creation so a blank frame never flashes.
      if (win && orbLoaded && !win.isDestroyed?.() && !win.isVisible?.()) {
        if (typeof win.showInactive === "function") win.showInactive();
        else if (typeof win.show === "function") win.show();
      }
    } else if (orbWindow && !orbWindow.isDestroyed?.()) {
      orbWindow.hide?.();
    }
  }

  function syncCompanion() {
    if (!isSupported()) return;
    // The shell is constructed before Electron is ready to expose screen.
    installDisplayListeners();
    syncGlobalShortcut();
    syncCompanionOrb();
    broadcastCompanionState();
  }

  /** @param {{ startPicker?: boolean }} [options] */
  function openCompanionBar(options = {}) {
    if (!isEnabled()) return;
    const win = ensureBarWindow();
    if (!win || win.isDestroyed()) return;
    setBarDodging(false);
    if (preferredBarPosition === null) {
      preferredBarPosition = companionConfig().barPosition;
    }
    const workArea = preferredBarPosition
      ? displayWorkAreaFor(preferredBarPosition)
      : cursorWorkArea();
    const bounds = computeBarBounds({
      workArea,
      barHeight,
      preferred: preferredBarPosition,
    });
    if (typeof win.setBounds === "function") {
      win.setBounds(bounds);
    }
    if (options?.startPicker === true) {
      picker.start();
    }
    barVisible = true;
    broadcastCompanionState();
    lastBarOpenAt = Date.now();
    barOpening = true;
    try {
      if (typeof win.setAlwaysOnTop === "function") {
        win.setAlwaysOnTop(true, "pop-up-menu");
      }
      win.show();
      win.moveTop?.();
      if (typeof win.focus === "function") win.focus();
    } finally {
      barOpening = false;
    }
  }

  function clearActiveSnapshotEphemera({ clearHistory = true } = {}) {
    const key = activeSpaceKey();
    if (!key) return false;
    const existing = snapshots.get(key);
    if (!existing) return false;
    const hadHistory =
      clearHistory && Array.isArray(existing.history) && existing.history.length > 0;
    const hadDictation = existing.dictation != null;
    const voice = existing.voice;
    const nextVoice =
      voice && voice.active !== true && (voice.phase === "failed" || voice.phase === "closed")
        ? { ...voice, phase: "idle" }
        : voice;
    if (!hadHistory && !hadDictation && nextVoice === voice) return false;
    snapshots.set(key, {
      ...existing,
      ...(clearHistory ? { history: [] } : {}),
      dictation: null,
      voice: nextVoice,
    });
    return true;
  }

  function clearAllSnapshotHistory() {
    let cleared = false;
    for (const [key, existing] of snapshots) {
      if (existing && Array.isArray(existing.history) && existing.history.length > 0) {
        snapshots.set(key, { ...existing, history: [] });
        cleared = true;
      }
    }
    for (const entry of ctx.spaces.values()) {
      if (entry?.view && !entry.view.webContents?.isDestroyed?.()) {
        entry.view.webContents.send(CHANNELS.companionCommand, { type: "clearHistory" });
      }
    }
    return cleared;
  }

  /**
   * Full teardown when the Orb renderer crashes or its window closes. The next
   * sync lazily creates a fresh Orb window.
   * @param {import("electron").BrowserWindow} win
   * @param {{ destroy?: boolean }} [options]
   */
  function teardownOrbWindow(win, { destroy = false } = {}) {
    if (orbWindow !== win) return;
    orbWindow = null;
    orbLoaded = false;
    orbDragGrab = null;
    if (destroy && !win.isDestroyed?.()) {
      win.destroy?.();
    }
  }

  /**
   * Full teardown when the bar window closes unexpectedly or its renderer crashes.
   * @param {import("electron").BrowserWindow} win
   * @param {{ destroy?: boolean }} [options]
   */
  function teardownBarWindow(win, { destroy = false } = {}) {
    if (barWindow !== win) return;
    barWindow = null;
    barVisible = false;
    barDodging = false;
    barDragGrab = null;
    barDragMoved = false;
    barDrafting = false;
    barDictating = false;
    barPinned = false;
    const reply = visibleReplyFor(activeSnapshot());
    if (reply && (reply.status === "done" || reply.status === "error")) {
      dismissedReplyRequestId = reply.requestId ?? "__dismissed__";
    }
    clearAllSnapshotHistory();
    clearActiveSnapshotEphemera({ clearHistory: false });
    dispatchToActiveSpace({ type: "cancelDictation" });
    picker.stop({ keepContexts: false });
    if (destroy && !win.isDestroyed?.()) {
      win.destroy?.();
    }
  }

  /** @param {{ fromBlur?: boolean }} [options] */
  function closeCompanionBar(options = {}) {
    setBarDodging(false);
    barDragGrab = null;
    barDragMoved = false;
    picker.stop({ keepContexts: false });
    const reply = visibleReplyFor(activeSnapshot());
    if (reply && (reply.status === "done" || reply.status === "error")) {
      dismissedReplyRequestId = reply.requestId ?? "__dismissed__";
    }
    const changed = barVisible || barDrafting || barDictating || barPinned;
    const wasPinned = barPinned;
    barVisible = false;
    barDrafting = false;
    barDictating = false;
    barPinned = false;
    let clearedHistory = false;
    if (!wasPinned || options?.fromBlur !== true) {
      clearedHistory = clearAllSnapshotHistory();
    }
    const clearedDictation = clearActiveSnapshotEphemera({ clearHistory: false });
    dispatchToActiveSpace({ type: "cancelDictation" });
    if (options?.fromBlur === true) {
      lastBlurDismissAt = Date.now();
    }
    if (barWindow && !barWindow.isDestroyed()) {
      barWindow.hide();
    }
    if (changed || reply !== null || clearedHistory || clearedDictation) {
      broadcastCompanionState();
    }
  }

  function focusBarWindow() {
    if (!isEnabled() || !barWindow || barWindow.isDestroyed() || !barWindow.isVisible?.()) return;
    setBarDodging(false);
    lastBarOpenAt = Date.now();
    barOpening = true;
    try {
      if (typeof barWindow.setAlwaysOnTop === "function") {
        barWindow.setAlwaysOnTop(true, "pop-up-menu");
      }
      barWindow.show?.();
      barWindow.moveTop?.();
      barWindow.focus?.();
    } finally {
      barOpening = false;
    }
  }

  function toggleCompanionBar() {
    if (barWindow && !barWindow.isDestroyed() && barWindow.isVisible()) {
      if (barPinned) {
        if (picker.isActive()) {
          setBarDodging(false);
          picker.stop({ keepContexts: true });
          focusBarWindow();
        } else {
          picker.start();
          focusBarWindow();
        }
        return;
      }
      if (picker.isActive()) {
        setBarDodging(false);
        picker.stop({ keepContexts: true });
        focusBarWindow();
        return;
      }
      if (hasActiveContextOrWork()) {
        const snapshot = activeSnapshot();
        const focused = typeof barWindow.isFocused === "function" ? barWindow.isFocused() : true;
        const reply = visibleReplyFor(snapshot);
        const dictating = barDictating || snapshot.dictation?.status === "transcribing";
        const busyTransfer = barSubmitting !== null || picker.isCapturing();
        const terminalReply =
          reply !== null && (reply.status === "done" || reply.status === "error");
        if (
          focused &&
          !dictating &&
          !busyTransfer &&
          terminalReply &&
          picker.stateView().contexts.length === 0 &&
          !barDrafting
        ) {
          closeCompanionBar();
          return;
        }
        if (focused && reply === null && !dictating && !busyTransfer) {
          picker.start();
        }
        focusBarWindow();
        return;
      }
      closeCompanionBar();
      return;
    }
    openCompanionBar({ startPicker: false });
  }

  /**
   * Updates companion preferences and synchronizes shortcut, orb, tray, and UI.
   * @param {unknown} rawPatch
   */
  function setCompanionSettings(rawPatch) {
    if (!rawPatch || typeof rawPatch !== "object") {
      return { ok: false, settings: companionSettingsView() };
    }
    const patch = /** @type {Record<string, unknown>} */ (rawPatch);
    /** @type {{ enabled?: boolean, orbVisible?: boolean, shortcut?: string | null, orbPosition?: { x: number, y: number } | null }} */
    const nextPatch = {};
    if (typeof patch.enabled === "boolean") {
      nextPatch.enabled = patch.enabled;
    }
    if (typeof patch.orbVisible === "boolean") {
      nextPatch.orbVisible = patch.orbVisible;
    }
    if (patch.resetShortcut === true) {
      nextPatch.shortcut = null;
    } else if (patch.shortcut !== undefined) {
      if (patch.shortcut === null) {
        nextPatch.shortcut = null;
      } else {
        const normalized = selection.normalizeCompanionShortcut(patch.shortcut);
        if (normalized === null) {
          return { ok: false, code: "invalid_shortcut", settings: companionSettingsView() };
        }
        nextPatch.shortcut = normalized;
      }
    }
    ctx.writeModel(selection.setCompanion(ctx.model, nextPatch));
    if (!isEnabled()) {
      clearBarSubmitting();
      closeCompanionBar();
    }
    syncGlobalShortcut();
    syncCompanionOrb();
    ctx.installMenu?.();
    broadcastCompanionSettings();
    return { ok: true, settings: companionSettingsView() };
  }

  /**
   * @param {string} spaceKey
   * @param {unknown} rawSnapshot
   */
  function updateCompanionSnapshot(spaceKey, rawSnapshot) {
    if (typeof spaceKey !== "string" || spaceKey === "") return;
    const callBefore = activeVoiceCallState();
    const previous = snapshots.get(spaceKey);
    const wasActive = previous?.voice?.active === true;
    const raw =
      rawSnapshot !== null && typeof rawSnapshot === "object"
        ? /** @type {Record<string, unknown>} */ (rawSnapshot)
        : null;
    const startIntent = raw?.voiceStart === true;
    const clean = sanitizeCompanionSnapshot(rawSnapshot);
    snapshots.set(spaceKey, clean);
    const nowActive = clean.voice?.active === true;
    if (startIntent && nowActive) {
      // A page asked for the microphone before it opens a session. Settle
      // ownership unconditionally, even when this Space still has an older
      // active snapshot and another Space holds the current owner.
      cancelBarDictationForVoiceStart();
      stopOtherVoiceSpaces(spaceKey);
      voiceOwnerKey = spaceKey;
    } else if (nowActive) {
      if (!wasActive) {
        cancelBarDictationForVoiceStart();
        if (voiceOwnerKey !== spaceKey) {
          // A call started from the Space page itself (not through the Bar)
          // takes ownership; the previous owner is stopped first.
          stopOtherVoiceSpaces(spaceKey);
          voiceOwnerKey = spaceKey;
        }
      } else if (voiceOwnerKey === null) {
        // The owner's snapshot was forgotten while this Space kept reporting a
        // live call; adopt it instead of hiding a microphone in use.
        stopOtherVoiceSpaces(spaceKey);
        voiceOwnerKey = spaceKey;
      }
    } else if (voiceOwnerKey === spaceKey) {
      voiceOwnerKey = null;
    }
    if (barSubmitting !== null && barSubmitting.spaceKey === spaceKey) {
      const matchedRequest = clean.reply?.requestId === barSubmitting.requestId;
      const supersededByDifferentReply =
        clean.reply !== null &&
        (clean.reply.requestId === null ||
          clean.reply.requestId !== barSubmitting.priorReplyRequestId);
      if (!clean.signedIn || matchedRequest || supersededByDifferentReply) {
        clearBarSubmitting();
      }
    }
    if (!clean.signedIn && spaceKey === activeSpaceKey()) {
      setBarDodging(false);
      barPinned = false;
      barDictating = false;
      dismissedReplyRequestId = null;
      picker.stop({ keepContexts: false });
    }
    syncTrayVoiceCall();
    syncVoiceKeepAlive();
    const callAfter = activeVoiceCallState();
    const callChanged =
      callBefore.active !== callAfter.active ||
      callBefore.spaceKey !== callAfter.spaceKey ||
      callBefore.botId !== callAfter.botId ||
      callBefore.botName !== callAfter.botName ||
      callBefore.phase !== callAfter.phase ||
      callBefore.muted !== callAfter.muted;
    if (spaceKey === activeSpaceKey() || callChanged) {
      broadcastCompanionState();
    }
  }

  /**
   * @param {string | null | undefined} spaceKey
   * @param {Record<string, unknown>} command
   */
  function dispatchToSpace(spaceKey, command) {
    const entry = spaceKey ? ctx.spaces.get(spaceKey) : null;
    if (!entry?.view || entry.view.webContents?.isDestroyed?.()) {
      return false;
    }
    entry.view.webContents.send(CHANNELS.companionCommand, command);
    return true;
  }

  /** @param {Record<string, unknown>} command */
  function dispatchToActiveSpace(command) {
    return dispatchToSpace(activeSpaceKey(), command);
  }

  /**
   * @param {string | null} spaceKey
   * @returns {boolean}
   */
  function stopVoiceInSpace(spaceKey) {
    if (spaceKey === null) return false;
    const snapshot = snapshots.get(spaceKey);
    if (snapshot?.voice?.active !== true) return false;
    return dispatchToSpace(spaceKey, { type: "stopVoice" });
  }

  /**
   * Stops every other Space that still reports a live call. The caller then
   * moves ownership to the new call and releases the preempted keep-alive.
   * @param {string | null} keepKey
   */
  function stopOtherVoiceSpaces(keepKey) {
    for (const [spaceKey, snapshot] of snapshots) {
      if (spaceKey === keepKey) continue;
      if (snapshot.voice?.active !== true) continue;
      stopVoiceInSpace(spaceKey);
    }
  }

  /** Retires an in-bar dictation before a call claims the microphone. */
  function cancelBarDictationForVoiceStart() {
    // Always advance: the Bar may have created its recorder before its
    // setBarDictating IPC reached the main process.
    barDictationCancelSeq += 1;
  }

  /** @param {string} botId */
  function startVoiceInActiveSpace(botId) {
    const targetKey = activeSpaceKey();
    const entry = targetKey ? ctx.spaces.get(targetKey) : null;
    if (!entry?.view || entry.view.webContents?.isDestroyed?.()) {
      return false;
    }
    // Only one call may hold the microphone: stop any other Space first and
    // release its background keep-alive before the new call starts.
    cancelBarDictationForVoiceStart();
    stopOtherVoiceSpaces(targetKey);
    voiceOwnerKey = targetKey;
    syncVoiceKeepAlive();
    // Tell the Bar to retire its recorder before the Space starts capturing.
    broadcastCompanionState();
    const sent = dispatchToSpace(targetKey, { type: "startVoice", botId });
    broadcastCompanionState();
    return sent;
  }

  function openOrbContextMenu() {
    if (!orbWindow || orbWindow.isDestroyed() || typeof Menu?.buildFromTemplate !== "function") {
      return;
    }
    const state = companionStateView();
    const template = buildOrbContextMenuTemplate({
      locale: ctx.effectiveLocale(),
      appName: ctx.appIdentity?.productName ?? "Neha",
      shortcutLabel: state.settings.effectiveShortcut,
      bots: state.bots,
      activeBotId: state.activeBotId,
      canVoice: state.voice?.canVoice !== false,
      onQuickAsk: () => openCompanionBar({ startPicker: false }),
      onPointAndChat: () => openCompanionBar({ startPicker: true }),
      onStartVoice: () => {
        if (!state.activeBotId) return;
        const sent = startVoiceInActiveSpace(state.activeBotId);
        if (!sent) ctx.showMainWindow();
      },
      onSelectBot: (botId) => {
        if (state.activeSpaceKey) {
          ctx.writeModel(selection.setCompanionLastBot(ctx.model, state.activeSpaceKey, botId));
          broadcastCompanionState();
        }
      },
      onOpenSettings: () => {
        ctx.showMainWindow();
        dispatchToActiveSpace({ type: "openSettings" });
      },
      onOpenNeha: () => ctx.showMainWindow(),
      onHideOrb: () => setCompanionSettings({ orbVisible: false }),
    });
    Menu.buildFromTemplate(template).popup({ window: orbWindow });
  }

  const handleCompanionAction = createCompanionActionHandler({
    ctx,
    electron,
    lib,
    picker,
    snapshots,
    ui: {
      get barWindow() {
        return barWindow;
      },
      get orbWindow() {
        return orbWindow;
      },
      get barDrafting() {
        return barDrafting;
      },
      set barDrafting(value) {
        barDrafting = value;
      },
      get barDictating() {
        return barDictating;
      },
      set barDictating(value) {
        barDictating = value;
      },
      get barPinned() {
        return barPinned;
      },
      set barPinned(value) {
        barPinned = value;
      },
      get barHeight() {
        return barHeight;
      },
      set barHeight(value) {
        barHeight = value;
      },
      get preferredBarPosition() {
        return preferredBarPosition;
      },
      set preferredBarPosition(value) {
        preferredBarPosition = value;
      },
      get barDragGrab() {
        return barDragGrab;
      },
      set barDragGrab(value) {
        barDragGrab = value;
      },
      get barDragMoved() {
        return barDragMoved;
      },
      set barDragMoved(value) {
        barDragMoved = value;
      },
      get orbDragGrab() {
        return orbDragGrab;
      },
      set orbDragGrab(value) {
        orbDragGrab = value;
      },
      get dismissedReplyRequestId() {
        return dismissedReplyRequestId;
      },
      set dismissedReplyRequestId(value) {
        dismissedReplyRequestId = value;
      },
      get lastBlurDismissAt() {
        return lastBlurDismissAt;
      },
      get barSubmitting() {
        return barSubmitting;
      },
      set barSubmitting(value) {
        barSubmitting = value;
      },
    },
    actions: {
      activeSpaceKey,
      activeVoiceCallState,
      broadcastCompanionState,
      clearActiveSnapshotEphemera,
      clearBarSubmitting,
      closeCompanionBar,
      companionStateView,
      dispatchToActiveSpace,
      dispatchToSpace,
      displayWorkAreaFor,
      focusBarWindow,
      hasActiveContextOrWork,
      isEnabled,
      openCompanionBar,
      openOrbContextMenu,
      setBarDodging,
      setCompanionSettings,
      startVoiceInActiveSpace,
      syncTrayVoiceCall,
    },
  });

  /** @param {{ force?: boolean }} [options] */
  function destroyCompanion({ force = false } = {}) {
    removeDisplayListeners();
    voiceOwnerKey = null;
    releaseVoiceKeepAlive();
    setBarDodging(false);
    barDragGrab = null;
    orbDragGrab = null;
    barPinned = false;
    clearBarSubmitting();
    picker.destroy({ force: force || ctx.quitting === true });
    if (registeredShortcut && globalShortcut) {
      try {
        globalShortcut.unregister(registeredShortcut);
      } catch {
        // Ignore teardown errors.
      }
      registeredShortcut = null;
    }
    const existingBar = barWindow;
    barWindow = null;
    if (existingBar && !existingBar.isDestroyed?.()) {
      existingBar.destroy?.();
    }
    const existingOrb = orbWindow;
    orbWindow = null;
    if (existingOrb && !existingOrb.isDestroyed?.()) {
      existingOrb.destroy?.();
    }
    orbLoaded = false;
  }

  /** @param {{ force?: boolean }} [options] */
  async function destroyCompanionAsync(options = {}) {
    destroyCompanion(options);
    await picker.waitForHelperExit();
  }

  return {
    activeVoiceCallState,
    broadcastCompanionPreferences,
    broadcastCompanionSettings,
    broadcastCompanionState,
    closeCompanionBar,
    companionSettingsView,
    companionStateView,
    destroyCompanion,
    destroyCompanionAsync,
    forgetCompanionSnapshot,
    handleCompanionAction,
    isCompanionBarPage,
    companionWindowRole,
    openCompanionBar,
    pickerHelperAlive: () => picker.helperAlive(),
    setCompanionSettings,
    syncCompanion,
    toggleCompanionBar,
    updateCompanionSnapshot,
  };
}

module.exports = {
  BAR_MAX_HEIGHT,
  BAR_MIN_HEIGHT,
  BAR_WIDTH,
  ORB_WINDOW_SIZE,
  buildOrbContextMenuTemplate,
  clampOrbPosition,
  companionSupported,
  computeBarBounds,
  createCompanionShell,
  defaultOrbPosition,
  resolveSelectedBotId,
  sanitizeCompanionSnapshot,
};
