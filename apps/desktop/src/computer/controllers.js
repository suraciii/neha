// Local Computer controller registry, lifecycle, restarts, status aggregation,
// and driver installation.
//
// This module is the sole owner of `ctx.computerControllers` mutations and the
// sole writer of `ctx.driverTask` / `ctx.driverTasksRunning`.

const { ensureDshCua, MANIFEST: DSH_CUA_MANIFEST, supportsDshCua } = require("../dsh-cua");
const { messages: desktopMessages } = require("../i18n");
const {
  aggregateComputerStatus,
  aggregateDriverState,
  computerRestartDelay,
  controllerInUse,
  errorMessage,
} = require("./policies");

/** @typedef {import("./policies").ComputerController} ComputerController */

/** The window that counts a finished Action as current work, outside the shell. */
const DEFAULT_REMOTE_ACTION_ACTIVE_MS = 5_000;

/**
 * @param {import("../shell-context").ShellDeps & {
 *   scheduleOfficeInstalls: () => void,
 * }} deps
 */
function createComputerControllers({ ctx, electron, lib, scheduleOfficeInstalls }) {
  const { app, dialog } = electron;
  const {
    MANIFEST,
    clearTimeout,
    ensureAgentDesktop,
    findPairing,
    logs,
    pairingWorkspace,
    path,
    process,
    removePairing,
    selection,
    setTimeout,
    spaceKey,
    stopComputerDaemon,
  } = lib;

  function resumeLocalComputer() {
    const controller = ctx.computerController(selection.LOCAL_KEY);
    if (controller.watcher || controller.daemon) return;
    if (!ctx.localOrigin || !ctx.localListening) return;
    ctx.watchForLocalLogin(ctx.localOrigin);
  }

  /** Stops and removes one Space's controller and its owned pairing.
   * @param {string} key
   */
  async function forgetComputerController(key) {
    ctx.removingSpaces.add(key);
    const controller = ctx.computerController(key);
    try {
      await ctx.stopController(controller, { force: true });
      await ctx.forgetOwnedPairing(controller, key);
      ctx.computerControllers.delete(key);
      ctx.updateSleepPrevention?.();
    } finally {
      ctx.removingSpaces.delete(key);
    }
  }

  /** Forgets the pairing under `key` when it is the controller's own.
   * @param {ComputerController} controller
   * @param {string} key
   */
  async function forgetOwnedPairing(controller, key) {
    const record = findPairing(ctx.binaryPath(), controller.configFile, key);
    if (record === null) return;
    const own = ctx.pairingFor(controller);
    if (own === null || own.computer !== record.computer) {
      throw new Error("the saved Local Computer pairing under that Space is another Space's");
    }
    const changed = await removePairing(ctx.binaryPath(), controller.home, record.space_key, {
      computer: record.computer,
    });
    if (changed) return;
    // Another writer replaced the record between the read and the conditional
    // delete. It is not this controller's to take, so the Space's cleanup stays
    // unfinished and can be tried again instead of being reported as done.
    const now = findPairing(ctx.binaryPath(), controller.configFile, key);
    if (now === null) return;
    throw new Error("another process changed the saved Local Computer pairing; try again");
  }

  /**
   * Returns the controller for `key`, creating one on first access.
   * @param {string} key
   * @returns {ComputerController}
   */
  function computerController(key) {
    let controller = ctx.computerControllers.get(key);
    if (!controller) {
      controller = {
        key,
        home: ctx.computerHome(),
        configFile: ctx.computerConfigFile(),
        // The Local Space keeps the path older releases gave it; a Hosted Space
        // gets a sibling root of its own, never a directory below the Local one.
        workspace:
          key === selection.LOCAL_KEY
            ? ctx.localComputerWorkspace()
            : ctx.hostedComputerWorkspace(key),
        daemon: undefined,
        pairing: undefined,
        watcher: undefined,
        // An explicit page retry, which replaces the login watcher while it runs.
        retrying: false,
        // The Space refused the saved pairing token: only an explicit Add or
        // Local Space connect may pair again, and nothing may restart the daemon
        // on its own.
        credentialRejected: false,
        // The last redacted failure the page was told about, kept for a page that
        // opens after the event.
        lastFailure: null,
        connect: undefined,
        pairingRequest: null,
        driverState: undefined,
        phase: "offline",
        status: "Offline",
        // A recent finished Action, when the daemon reported one. The raw status
        // stays authoritative; this only names remote work while the Space is
        // otherwise idle.
        activity: undefined,
        // Actions the daemon started and has not yet ended. A second Bot may
        // work on the same controller while the first Action runs.
        activeActions: 0,
        // A restart requested while this controller was busy, run when idle.
        pendingRestart: false,
        // A delayed flush after a cancelled Action left the controller idle.
        idleRestartTimer: undefined,
        // A daemon that exited unexpectedly comes back on a bounded backoff.
        restartTimer: undefined,
        restartAttempt: 0,
        // Every explicit stop invalidates work captured by an older dialog,
        // pairing wait, or driver restart.
        generation: 0,
        restartRequested: false,
      };
      ctx.computerControllers.set(key, controller);
    }
    return controller;
  }

  /**
   * Moves an existing controller when a Space settles to a new origin key.
   * @param {string} fromKey
   * @param {string} toKey
   * @returns {ComputerController | null}
   */
  function rekeyController(fromKey, toKey) {
    const controller = ctx.computerControllers.get(fromKey);
    if (!controller) return null;
    if (fromKey !== toKey) {
      ctx.computerControllers.delete(fromKey);
      controller.key = toKey;
      ctx.computerControllers.set(toKey, controller);
    }
    return controller;
  }

  /** The origin the controller's Space serves, or null before it is known.
   * @param {string | null} key
   */
  function spaceOriginFor(key) {
    if (key === selection.LOCAL_KEY) return ctx.localOrigin ?? null;
    const live = key === null ? undefined : ctx.spaces.get(key)?.origin;
    if (typeof live === "string") return live;
    const saved = key === null ? null : selection.addressOf(ctx.model, key);
    return saved === null ? null : selection.originKey(saved);
  }

  /** The stable Space key a controller's pairing records use.
   * @param {ComputerController} controller
   */
  function pairingKeyFor(controller) {
    const origin = ctx.spaceOriginFor(controller.key);
    if (origin !== null) return spaceKey(origin);
    // A Space the catalog dropped may no longer be in the model, but its key is
    // still the origin the shell saved and the pairing table names.
    return controller.key === selection.LOCAL_KEY ? null : spaceKey(controller.key);
  }

  /** The controller's own view of its pairing record, or null.
   * @param {ComputerController} controller
   */
  function pairingFor(controller) {
    const origin = ctx.spaceOriginFor(controller.key);
    return origin === null ? null : findPairing(ctx.binaryPath(), controller.configFile, origin);
  }

  /** The Workspace a saved pairing already names, or the controller's own.
   * @param {ComputerController} controller
   */
  function computerWorkspaceFor(controller) {
    const origin = ctx.spaceOriginFor(controller.key);
    const saved =
      origin === null ? null : pairingWorkspace(ctx.binaryPath(), controller.configFile, origin);
    if (saved !== null) return saved;
    // A Local controller may be created before the Local Space's origin is
    // known. Its fallback can depend on other Spaces' pairings, so derive it
    // again instead of caching the unoccupied default from controller creation.
    return controller.key === selection.LOCAL_KEY
      ? ctx.localComputerWorkspace()
      : controller.workspace;
  }

  /**
   * @param {ComputerController} controller
   */
  function controllerDaemonLive(controller) {
    const child = controller.daemon;
    return Boolean(child && child.exitCode === null && child.signalCode === null);
  }

  /**
   * @param {ComputerController} controller
   */
  function controllerBusy(controller) {
    return Boolean(
      controller.daemon ||
        controller.pairing ||
        controller.watcher ||
        controller.connect ||
        controller.pairingRequest,
    );
  }

  /** How long a crashed controller waits before its next automatic restart.
   * @param {number} attempt
   */
  function shellComputerRestartDelay(attempt) {
    return computerRestartDelay(attempt, {
      baseMs: ctx.COMPUTER_RESTART_BASE_MS,
      maxMs: ctx.COMPUTER_RESTART_MAX_MS,
    });
  }

  /** Drops a restart waiting for its backoff to lapse.
   * @param {ComputerController} controller
   */
  function cancelControllerRestart(controller) {
    if (controller.restartTimer === undefined) return;
    clearTimeout(controller.restartTimer);
    controller.restartTimer = undefined;
  }

  /** Whether this controller still has a saved pairing that may run daemons.
   * @param {ComputerController} controller
   */
  function controllerPaired(controller) {
    if (controller.key === selection.LOCAL_KEY) return true;
    const state = ctx.pairingState(controller);
    return state.paired && state.error === null;
  }

  /**
   * Schedules one crashed controller to start again on a bounded backoff.
   *
   * Only a rejected credential or an explicit stop (Quit, update, removal, or
   * the page's own retry) ends the loop: a daemon that died because the network
   * or the Space was briefly unreachable comes back on its own. The delay grows
   * without bound up to `COMPUTER_RESTART_MAX_MS`, and a connected daemon resets
   * the attempt counter.
   * @param {ComputerController} controller
   */
  function scheduleControllerRestart(controller) {
    if (controller.restartTimer !== undefined) return;
    if (ctx.quitting || controller.credentialRejected) return;
    if (ctx.computerControllers.get(controller.key) !== controller) return;
    if (!controllerPaired(controller)) return;
    const delay = shellComputerRestartDelay(controller.restartAttempt);
    controller.restartAttempt += 1;
    controller.restartTimer = setTimeout(() => {
      controller.restartTimer = undefined;
      if (ctx.quitting || controller.credentialRejected) return;
      if (ctx.computerControllers.get(controller.key) !== controller) return;
      if (!controllerPaired(controller)) return;
      if (controller.key === selection.LOCAL_KEY) {
        ctx.resumeLocalComputer();
        return;
      }
      if (ctx.controllerBusy(controller)) return;
      const origin = ctx.spaceOriginFor(controller.key);
      if (origin === null) return;
      ctx.runLocalComputer(controller, origin);
    }, delay);
    controller.restartTimer?.unref?.();
  }

  /** The configured in-use window, or the built-in one outside the shell. */
  function remoteActionWindow() {
    const configured = ctx.REMOTE_ACTION_ACTIVE_MS;
    return Number.isFinite(configured) && configured > 0
      ? configured
      : DEFAULT_REMOTE_ACTION_ACTIVE_MS;
  }

  /** The Space a remote-work state names for this controller.
   * @param {Pick<ComputerController, "key">} controller
   */
  function computerUseName(controller) {
    if (controller.key === selection.LOCAL_KEY) return "your Local Space";
    return ctx.labelFor(controller.key) || "a Space";
  }

  /** Stops counting a finished Action as current work.
   * @param {ComputerController} controller
   */
  function clearRemoteAction(controller) {
    const activity = controller.activity;
    if (!activity) return;
    clearTimeout(activity.timer);
    controller.activity = undefined;
  }

  /**
   * Counts one started remote Action as current work.
   * @param {ComputerController} controller
   */
  function noteRemoteActionStart(controller) {
    if (controller.daemon === undefined) return;
    cancelIdleRestart(controller);
    controller.activeActions += 1;
    clearRemoteAction(controller);
    /** @type {{ until: number, timer?: any }} */
    const activity = { until: Number.POSITIVE_INFINITY };
    controller.activity = activity;
    ctx.installMenu();
  }

  /**
   * @param {ComputerController} controller
   */
  function noteRemoteAction(controller) {
    if (controller.daemon === undefined) return;
    controller.activeActions = Math.max(0, controller.activeActions - 1);
    if (controller.activeActions > 0) {
      ctx.installMenu();
      return;
    }
    cancelIdleRestart(controller);
    const window = remoteActionWindow();
    clearRemoteAction(controller);
    /** @type {{ until: number, timer?: any }} */
    const activity = { until: Date.now() + window };
    activity.timer = setTimeout(() => {
      if (controller.activity !== activity) return;
      clearTimeout(activity.timer);
      controller.activity = undefined;
      if (ctx.quitting !== true) ctx.installMenu();
      flushPendingRestart(controller);
    }, window + 50);
    activity.timer?.unref?.();
    controller.activity = activity;
    ctx.installMenu();
  }

  /**
   * The status the native menu and tray show for one controller.
   * @param {ComputerController} controller
   */
  function computerStatusLabel(controller) {
    if (controller.status === "Online" && controllerInUse(controller)) {
      return `In use by ${computerUseName(controller)}`;
    }
    return controller.status;
  }

  /** The state the active Space's Local Computer menu item names. */
  function activeComputerState() {
    const key = ctx.rootActive || ctx.activeKey === ctx.LAUNCHER_KEY ? null : ctx.activeKey;
    if (key === null || key === undefined) return null;
    if (ctx.removingSpaces.has(key)) return null;
    if (key !== selection.LOCAL_KEY && selection.addressOf(ctx.model, key) === null) return null;
    const controller = ctx.computerController(key);
    return {
      key,
      label: ctx.labelFor(key),
      status: controller.phase === "pairing" ? "Pairing" : computerStatusLabel(controller),
      inUse: controllerInUse(controller),
    };
  }

  /** The highest-priority state across every Space, for the menu and the tray. */
  function shellAggregateComputerStatus() {
    return aggregateComputerStatus(ctx.computerControllers.values(), {
      useName: computerUseName,
      isOnline: ctx.controllerOnline,
    });
  }

  function shellAggregateDriverState() {
    return aggregateDriverState(ctx.computerControllers.values());
  }

  /**
   * @param {ComputerController} controller
   * @param {string} status
   */
  function setControllerStatus(controller, status) {
    let clearedActivity = false;
    if (status === "Offline") {
      clearedActivity = controller.activeActions !== 0 || controller.activity !== undefined;
      controller.activeActions = 0;
      clearRemoteAction(controller);
    }
    if (controller.status !== status) {
      controller.status = status;
      if (controller.phase !== "pairing") {
        controller.phase = status === "Offline" ? "offline" : "online";
      }
      ctx.updateSleepPrevention?.();
      ctx.installMenu();
      ctx.refreshSpaceLists?.();
    } else if (clearedActivity) {
      // A late Action can arrive after the Space already reported Offline, so
      // clearing it must still refresh the menu.
      ctx.installMenu();
    }
    // A cancelled Action owns a delayed flush for one idle window; an Online
    // report inside that window must not restart the daemon ahead of it.
    if (status === "Online" && controller.idleRestartTimer === undefined) {
      flushPendingRestart(controller);
    }
  }

  /**
   * Stops one controller's daemon, watcher, pairing child, and pairing request.
   * @param {ComputerController} controller
   * @param {{ force?: boolean, preservePairingRequest?: boolean }} [options]
   */
  function stopController(controller, { force = false, preservePairingRequest = false } = {}) {
    controller.generation += 1;
    controller.restartRequested = false;
    controller.pendingRestart = false;
    controller.reportConnectFailure = false;
    cancelIdleRestart(controller);
    cancelControllerRestart(controller);
    if (controller.pairingRequest && !preservePairingRequest) {
      controller.pairingRequest.cancelled = true;
      controller.pairingRequest = null;
    }
    if (controller.connect) {
      controller.connect.cancelled = true;
      controller.connect.abort?.abort();
      controller.connect = undefined;
    }
    if (controller.watcher) {
      controller.watcher.abort();
      controller.watcher = undefined;
    }
    let pairingClosed = Promise.resolve();
    if (controller.pairing) {
      const child = controller.pairing;
      controller.pairing = undefined;
      pairingClosed = ctx.waitForChildClose(child);
      ctx.killTree(child);
    }
    // Keep the live status until that child closes, so Quit and update cleanup
    // wait for the real exit instead of reporting a daemon gone too early.
    const child = controller.daemon;
    const stopped = stopComputerDaemon(child, { force, log: ctx.log });
    if (ctx.mainWindow) ctx.installMenu();
    return Promise.all([stopped, pairingClosed]).then(async () => {
      // A child that exited before its "close" event still held this handle.
      // Clear it here so hasLocalServices() and quiesce() observe one state.
      if (controller.daemon === child) controller.daemon = undefined;
      controller.phase = "offline";
      controller.status = "Offline";
      controller.activeActions = 0;
      clearRemoteAction(controller);
      ctx.updateSleepPrevention?.();
      ctx.installMenu();
    });
  }

  function stopAllLocalComputers({ force = false } = {}) {
    return Promise.all(
      [...ctx.computerControllers.values()].map((controller) =>
        ctx.stopController(controller, { force }),
      ),
    );
  }

  /**
   * Makes sure the app control driver is installed for one controller.
   * @param {ComputerController} controller
   */
  function installDriver(controller) {
    if (controller.driverState === "installing") return;
    const retry = controller.driverState === "unavailable";
    controller.driverState = "installing";
    ctx.driverTasksRunning += 1;
    ctx.markLocalServiceStarted();
    ctx.installMenu();
    // A stopped session can still be cleaning its staging directory. Serialize
    // installs across sessions, without ever delaying pairing or the daemon.
    ctx.driverTask = ctx.driverTask
      .then(async () => {
        const manifest = app.isPackaged
          ? path.join(process.resourcesPath, MANIFEST)
          : path.join(ctx.REPO_ROOT, "eng", "agent-desktop", MANIFEST);
        const dshCuaManifest = app.isPackaged
          ? path.join(process.resourcesPath, DSH_CUA_MANIFEST)
          : path.join(ctx.REPO_ROOT, "eng", "dsh-cua", DSH_CUA_MANIFEST);
        try {
          let changed;
          if (supportsDshCua()) {
            try {
              changed = await ensureDshCua(ctx.computerHome(), dshCuaManifest, { log: ctx.log });
              if (changed) ctx.log("installed the DSH Computer Use native helper");
            } catch (error) {
              // Keep the existing app control driver available if the upstream
              // helper cannot be installed on this machine.
              ctx.log("could not install the DSH Computer Use native helper:", errorMessage(error));
              changed = await ensureAgentDesktop(ctx.computerHome(), manifest, { log: ctx.log });
            }
          } else {
            changed = await ensureAgentDesktop(ctx.computerHome(), manifest, { log: ctx.log });
          }
          controller.driverState = "installed";
          // A daemon that was already running advertised its old capabilities.
          // Wait for that exact child to exit before starting its replacement.
          if ((changed || retry) && ctx.controllerDaemonLive(controller)) {
            ctx.restartControllerDaemon(controller, { deferIfBusy: true });
          }
        } catch (error) {
          controller.driverState = "unavailable";
          ctx.log("could not install the app control driver:", errorMessage(error));
        }
        ctx.installMenu();
      })
      .finally(() => {
        ctx.driverTasksRunning -= 1;
      });
    // The office runtime and document engine are independent background
    // tasks: they start after the driver install settles, but pairing, daemon
    // startup, and the driver task itself never wait for them.
    const driverTask = ctx.driverTask;
    void driverTask.then(
      () => scheduleOfficeInstalls(),
      () => scheduleOfficeInstalls(),
    );
  }

  /** Whether a controller must finish its work before a daemon restart.
   * @param {ComputerController} controller
   */
  function controllerRestartBusy(controller) {
    return (
      controller.activeActions > 0 ||
      ctx.controllerInUse(controller) ||
      controller.status === "Being watched remotely" ||
      controller.status === "Controlled remotely"
    );
  }

  /** Cancels a restart waiting out its idle window.
   * @param {ComputerController} controller
   */
  function cancelIdleRestart(controller) {
    if (controller.idleRestartTimer === undefined) return;
    clearTimeout(controller.idleRestartTimer);
    controller.idleRestartTimer = undefined;
  }

  /** Waits out one idle Action window before restarting a controller whose
   * pending restart followed a cancelled Action, so a following Action can
   * claim the daemon before a restart stops it.
   * @param {ComputerController} controller
   */
  function scheduleIdleRestart(controller) {
    if (!controller.pendingRestart || controller.idleRestartTimer !== undefined) return;
    controller.idleRestartTimer = setTimeout(() => {
      controller.idleRestartTimer = undefined;
      flushPendingRestart(controller);
    }, remoteActionWindow());
    controller.idleRestartTimer?.unref?.();
  }

  /** Restarts a daemon whose earlier restart waited for the controller to be idle.
   * @param {ComputerController} controller
   */
  function flushPendingRestart(controller) {
    if (!controller.pendingRestart) return;
    if (ctx.quitting || controller.credentialRejected) return;
    if (ctx.computerControllers.get(controller.key) !== controller) return;
    if (!ctx.controllerDaemonLive(controller)) return;
    if (controllerRestartBusy(controller)) return;
    cancelIdleRestart(controller);
    controller.pendingRestart = false;
    ctx.restartControllerDaemon(controller);
  }

  /** Restarts one daemon after its driver or managed runtime changed, without
   * touching its consent. With `deferIfBusy`, a controller running an Action or
   * watched remotely keeps working until it returns to idle.
   * @param {ComputerController} controller
   * @param {{ deferIfBusy?: boolean }} [options]
   */
  function restartControllerDaemon(controller, { deferIfBusy = false } = {}) {
    if (controller.credentialRejected || ctx.quitting) return;
    if (ctx.computerControllers.get(controller.key) !== controller) return;
    const origin = ctx.spaceOriginFor(controller.key);
    if (origin === null) return;
    if (deferIfBusy && controllerRestartBusy(controller)) {
      controller.pendingRestart = true;
      return;
    }
    controller.pendingRestart = false;
    cancelIdleRestart(controller);
    cancelControllerRestart(controller);
    controller.restartRequested = true;
    if (!ctx.controllerDaemonLive(controller)) {
      controller.restartRequested = false;
      const generation = controller.generation;
      void ctx.startControllerDaemon(controller, origin).catch((/** @type {unknown} */ error) => {
        ctx.log("the Local Computer could not restart:", errorMessage(error));
        if (generation === controller.generation) scheduleControllerRestart(controller);
      });
      return;
    }
    void stopComputerDaemon(controller.daemon, { log: ctx.log });
  }

  /** Starts one paired remote controller, unless it is already running.
   * @param {ComputerController} controller
   */
  function startPairedController(controller) {
    if (controller.key === selection.LOCAL_KEY) return false;
    if (controller.credentialRejected || ctx.quitting) return false;
    if (ctx.controllerBusy(controller)) return false;
    const origin = ctx.spaceOriginFor(controller.key);
    if (origin === null) return false;
    const state = ctx.pairingState(controller);
    if (!state.paired || state.error !== null) return false;
    cancelControllerRestart(controller);
    // Saved pairings start without installDriver, so every paired controller
    // schedules the managed runtime and engine before its daemon advertises
    // the machine.
    scheduleOfficeInstalls();
    ctx.runLocalComputer(controller, origin);
    return true;
  }

  /** Brings every saved remote Space this computer was explicitly paired with online. */
  function startSavedComputerControllers() {
    for (const entry of ctx.model?.remotes ?? []) {
      const key = selection.originKey(entry.url);
      if (key === null) continue;
      startPairedController(ctx.computerController(key));
    }
  }

  /** Restarts every daemon an aborted update or failed Quit stopped. */
  function resumeComputerControllers() {
    for (const controller of ctx.computerControllers.values()) {
      startPairedController(controller);
    }
    // The Local Space's own computer resumes with it; update cleanup stops it
    // without clearing this Space's origin, so a running Space can restart it.
    ctx.resumeLocalComputer();
  }

  /** Per saved Space, whether this computer is joined to it and whether its daemon is online. */
  function computerSpaceVisibility() {
    /** @type {Record<string, any>} */
    const visibility = {};
    if (ctx.model?.local) {
      const controller = ctx.computerControllers.get(selection.LOCAL_KEY);
      visibility[selection.LOCAL_KEY] = {
        thisComputer: true,
        computerOnline: Boolean(
          controller && ctx.controllerDaemonLive(controller) && ctx.controllerOnline(controller),
        ),
      };
    }
    for (const entry of ctx.model?.remotes ?? []) {
      const key = selection.originKey(entry.url);
      if (key === null) continue;
      const controller = ctx.computerController(key);
      const state = ctx.pairingState(controller);
      const paired = state.paired && state.error === null && !controller.credentialRejected;
      visibility[key] = {
        thisComputer: paired,
        computerOnline: Boolean(
          paired && ctx.controllerDaemonLive(controller) && ctx.controllerOnline(controller),
        ),
      };
    }
    return visibility;
  }

  /** Shows the same local-start failure in the window and the log tail.
   * @param {unknown} error
   */
  function showLocalStartFailure(error) {
    const failure = /** @type {{ portConflict?: boolean, message?: string }} */ (error);
    // A taken Remote Access port already showed its own actionable dialog,
    // which points at the setting that fixes it.
    if (failure?.portConflict === true) return;
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    const tail = logs.tail(app);
    // The log keeps the underlying error, log path, and tail; the native dialog
    // shows only the calm user-facing explanation.
    ctx.log("the Local Space could not start:", logs.redactText(errorMessage(error)));
    ctx.log("the Local Space log is at", logs.logFile(app));
    if (tail) ctx.log("the Local Space log tail:", tail);
    dialog.showErrorBox(copy.startFailureTitle, copy.startFailureDefault);
  }

  return {
    activeComputerState,
    aggregateComputerStatus: shellAggregateComputerStatus,
    aggregateDriverState: shellAggregateDriverState,
    cancelControllerRestart,
    cancelIdleRestart,
    clearRemoteAction,
    computerController,
    computerRestartDelay: shellComputerRestartDelay,
    computerSpaceVisibility,
    computerWorkspaceFor,
    controllerBusy,
    controllerDaemonLive,
    forgetComputerController,
    forgetOwnedPairing,
    installDriver,
    noteRemoteAction,
    noteRemoteActionStart,
    pairingFor,
    pairingKeyFor,
    rekeyController,
    restartControllerDaemon,
    resumeComputerControllers,
    resumeLocalComputer,
    scheduleControllerRestart,
    scheduleIdleRestart,
    setControllerStatus,
    showLocalStartFailure,
    spaceOriginFor,
    startSavedComputerControllers,
    stopAllLocalComputers,
    stopController,
  };
}

module.exports = { createComputerControllers };
