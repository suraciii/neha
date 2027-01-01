// Device-local desktop power control and desktop session events.
//
// Two local tiers keep this computer reachable from a phone: tier 1 prevents
// app suspension while a paired Space or Remote Access needs this machine, and
// tier 2 keeps the display awake while its owner explicitly asks and power is
// connected. Both pause on battery. The same powerMonitor session events are
// forwarded to every live daemon so the Space learns about a lock or unlock
// within a second instead of waiting for its heartbeat.

const { sendDesktopInboundEvent } = require("./local-computer");
const { CHANNELS } = require("./ipc-channels");
const { createSleepBlocker, shouldPreventDisplaySleep, shouldPreventSleep } = require("./power");
const selection = require("./selection");

/**
 * @typedef {import("./shell-context").ShellContext} ShellContext
 * @param {import("./shell-context").ShellDeps} deps
 */
function createDesktopPowerShell({ ctx, electron }) {
  const { powerMonitor, powerSaveBlocker } = electron;
  const log = (/** @type {string} */ message) => ctx.log?.(message);

  ctx.sleepBlocker = createSleepBlocker({
    powerSaveBlocker,
    type: "prevent-app-suspension",
    label: "Keep awake",
    log,
  });
  ctx.autoLockBlocker = createSleepBlocker({
    powerSaveBlocker,
    type: "prevent-display-sleep",
    label: "Prevent auto-lock",
    log,
  });

  function readOnAc() {
    try {
      if (typeof powerMonitor?.isOnBatteryPower === "function") {
        return powerMonitor.isOnBatteryPower() !== true;
      }
    } catch {
      // A missing or failing power query reads as plugged in.
    }
    return true;
  }

  let onAc = readOnAc();
  let lastStatusKey = "";
  let lastSentPowerKey = "";
  let listenersInstalled = false;

  /** Whether any paired Space is online here through a live daemon. */
  function hasConnectedPairedSpace() {
    const controllers = ctx.computerControllers;
    if (!controllers || typeof controllers.values !== "function") return false;
    for (const controller of controllers.values()) {
      try {
        if (!ctx.controllerDaemonLive?.(controller)) continue;
        if (!ctx.controllerOnline?.(controller)) continue;
        if (ctx.pairingFor?.(controller) === null) continue;
        return true;
      } catch {
        // An unreadable pairing table is not a confirmed pairing.
      }
    }
    return false;
  }

  function computeState() {
    const power = selection.desktopPowerConfig(ctx.model);
    const remote = selection.remoteAccessConfig(ctx.model);
    const keepAwakeActive = shouldPreventSleep({
      remoteEnabled: remote.enabled,
      spaceRunning: Boolean(ctx.server),
      hasConnectedPairedSpace: hasConnectedPairedSpace(),
      keepAwake: power.keepAwake,
      onAc,
    });
    const preventAutoLockActive = shouldPreventDisplaySleep({
      preventAutoLock: power.preventAutoLock,
      onAc,
    });
    return {
      keepAwake: power.keepAwake,
      preventAutoLock: power.preventAutoLock,
      onAc,
      keepAwakeActive,
      preventAutoLockActive,
      batteryPaused: power.preventAutoLock && !onAc,
    };
  }

  /** The tray and native menus read the two switches and their live state. */
  function desktopPowerStatus() {
    return computeState();
  }

  /** The trusted launcher reads the same state through its narrow bridge. */
  function desktopPowerView() {
    return computeState();
  }

  /** The environment a managed daemon reads for its greeting facts. */
  function desktopPowerEnv() {
    const state = computeState();
    return {
      NEHA_DESKTOP_KEEP_AWAKE: state.keepAwakeActive ? "1" : "0",
      NEHA_DESKTOP_PREVENT_AUTO_LOCK: state.preventAutoLockActive ? "1" : "0",
    };
  }

  function liveDaemonChildren() {
    /** @type {import("node:child_process").ChildProcess[]} */
    const children = [];
    const controllers = ctx.computerControllers;
    if (!controllers || typeof controllers.values !== "function") return children;
    for (const controller of controllers.values()) {
      const child = controller?.daemon;
      if (!child) continue;
      if (child.exitCode !== null || child.signalCode !== null) continue;
      children.push(child);
    }
    return children;
  }

  /**
   * Writes one control event to every live managed daemon.
   * @param {Record<string, unknown>} event
   * @returns {boolean}
   */
  function sendDesktopEvent(event) {
    let sent = false;
    for (const child of liveDaemonChildren()) {
      if (sendDesktopInboundEvent(child, event, log)) sent = true;
    }
    return sent;
  }

  function sendPowerStateToDaemons(/** @type {ReturnType<typeof computeState>} */ state) {
    const key = `${state.keepAwakeActive ? "1" : "0"}:${state.preventAutoLockActive ? "1" : "0"}`;
    if (key === lastSentPowerKey) return;
    lastSentPowerKey = key;
    sendDesktopEvent({
      event: "desktop_power",
      keep_awake: state.keepAwakeActive,
      prevent_auto_lock: state.preventAutoLockActive,
    });
  }

  /** @param {unknown} view */
  function broadcastDesktopPowerChanged(view) {
    const contents = ctx.launcherView?.webContents;
    if (!contents || contents.isDestroyed()) return;
    contents.send(CHANNELS.desktopPowerChanged, view);
  }

  /** Applies both blockers and the live Space-visible power facts. */
  function updateDesktopPower() {
    const state = computeState();
    ctx.sleepBlocker.applyActive(state.keepAwakeActive);
    ctx.autoLockBlocker.applyActive(state.preventAutoLockActive);
    sendPowerStateToDaemons(state);
    const key = JSON.stringify(state);
    if (key !== lastStatusKey) {
      lastStatusKey = key;
      ctx.installMenu?.();
      broadcastDesktopPowerChanged(state);
    }
    return state;
  }

  /** The shell's older sleep-prevention entry point now updates both tiers. */
  function updateSleepPrevention() {
    return updateDesktopPower();
  }

  /**
   * Saves one local power switch. Only this trusted shell calls it: no Space
   * page or phone reaches it, so a remote reader can never turn either tier on.
   * @param {unknown} patch
   */
  function setDesktopPower(patch) {
    if (!patch || typeof patch !== "object" || Array.isArray(patch)) {
      return {
        ok: false,
        code: "desktop_power.invalid",
        message: "Desktop power settings are invalid.",
      };
    }
    try {
      ctx.writeModel(selection.setDesktopPower(ctx.model, patch));
    } catch (error) {
      log(
        `the desktop power settings could not be saved: ${
          /** @type {{ message?: unknown }} */ (error)?.message ?? String(error)
        }`,
      );
      return {
        ok: false,
        code: "desktop_power.save_failed",
        message: "Desktop power settings could not be saved.",
      };
    }
    const view = updateDesktopPower();
    ctx.broadcastRemoteAccessChanged?.(ctx.remoteAccessView());
    return { ok: true, view };
  }

  function onBattery() {
    onAc = false;
    updateDesktopPower();
  }

  function onAcPower() {
    onAc = true;
    updateDesktopPower();
  }

  function onUnlockScreen() {
    sendDesktopEvent({ event: "desktop_unlocked" });
  }

  function onLockScreen() {
    sendDesktopEvent({ event: "desktop_locked" });
  }

  function installPowerListeners() {
    if (listenersInstalled || typeof powerMonitor?.on !== "function") return;
    powerMonitor.on("on-battery", onBattery);
    powerMonitor.on("on-ac", onAcPower);
    powerMonitor.on("unlock-screen", onUnlockScreen);
    powerMonitor.on("lock-screen", onLockScreen);
    listenersInstalled = true;
  }

  function stopDesktopPower() {
    if (listenersInstalled && typeof powerMonitor?.removeListener === "function") {
      powerMonitor.removeListener("on-battery", onBattery);
      powerMonitor.removeListener("on-ac", onAcPower);
      powerMonitor.removeListener("unlock-screen", onUnlockScreen);
      powerMonitor.removeListener("lock-screen", onLockScreen);
    }
    listenersInstalled = false;
  }

  installPowerListeners();
  updateDesktopPower();

  return {
    broadcastDesktopPowerChanged,
    desktopPowerEnv,
    desktopPowerStatus,
    desktopPowerView,
    sendDesktopEvent,
    setDesktopPower,
    stopDesktopPower,
    updateDesktopPower,
    updateSleepPrevention,
  };
}

module.exports = { createDesktopPowerShell };
