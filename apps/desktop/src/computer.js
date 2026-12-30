// // Local Computer control.
//
// One controller per Space owns that Space's daemon, pairing transaction, login
// watcher, driver state, and status. Pairings live in the CLI-owned computer
// table; this module never writes it. A caller reaches this domain through the
// shared ctx.

const { CHANNELS } = require("./ipc-channels");
const { ensureDshCua, MANIFEST: DSH_CUA_MANIFEST, supportsDshCua } = require("./dsh-cua");
const { MANIFEST: OFFICE_ENGINE_MANIFEST } = require("./office-engine");
const { messages: desktopMessages } = require("./i18n");
const { redactText: defaultRedactText } = require("./logs");
const { spaceEndpoints } = require("./generated/endpoints");

/** @typedef {{ key: string, home: string, configFile: string, workspace: string, daemon: any, pairing: any, watcher: any, retrying: boolean, credentialRejected: boolean, lastFailure: string | null, connect: any, pairingRequest: any, driverState: string | undefined, phase: string, status: string, activity: { until: number, timer?: any } | undefined, activeActions: number, pendingRestart: boolean, idleRestartTimer: any, restartTimer: any, restartAttempt: number, generation: number, restartRequested: boolean, [key: string]: any }} ComputerController */
/** @typedef {{ name: string, value: string, secure?: boolean, [key: string]: any }} Cookie */
/** @typedef {{ key: string, controller: ComputerController, origin: string, generation: number, cancelled: boolean, abort?: AbortController, [key: string]: any }} PairingRequest */
/** @typedef {{ controller: ComputerController, request: PairingRequest, origin: string, generation: number, spaceKey: string | null, workspace: string, token: string, pollSecret: string, device: string | null, expiresIn: number, interval: number, cancelled: boolean, abort: AbortController, done?: Promise<void>, settle?: () => void, expiresAt?: number, [key: string]: any }} PairingSession */

/**
 * @param {unknown} error
 * @returns {string}
 */
function errorMessage(error) {
  return /** @type {{ message?: string }} */ (error)?.message || String(error);
}

/**
 * Whether one controller currently reports an online state.
 * @param {Pick<ComputerController, "status">} controller
 */
function controllerOnline(controller) {
  return (
    controller.status === "Online" ||
    controller.status === "Being watched remotely" ||
    controller.status === "Controlled remotely" ||
    controller.status === "Update available"
  );
}

/**
 * Whether the daemon is alive but waiting on an update before it can work.
 *
 * The daemon runs its own wide retry in this state, so the shell must not
 * treat the missed greeting as a failed start and restart it on the short
 * connect timeout.
 * @param {Pick<ComputerController, "status">} controller
 */
function controllerAwaitingUpdate(controller) {
  return controller.status === "Needs update" || controller.status === "Space needs update";
}

/**
 * How long a crashed controller waits before its next automatic restart.
 * @param {number} attempt
 * @param {{ baseMs?: number, maxMs?: number }} [options]
 */
function computerRestartDelay(attempt, { baseMs = 1_000, maxMs = 60_000 } = {}) {
  const base = Number.isFinite(baseMs) && baseMs > 0 ? baseMs : 1_000;
  const maximum = Number.isFinite(maxMs) && maxMs > 0 ? maxMs : 60_000;
  const step = Number.isFinite(attempt) ? Math.max(0, Math.floor(attempt)) : 0;
  return Math.min(base * 2 ** Math.min(step, 30), maximum);
}

/**
 * Whether the daemon has reported remote work inside the current window.
 * @param {Pick<ComputerController, "activity">} controller
 * @param {number} [now]
 */
function controllerInUse(controller, now = Date.now()) {
  const activity = controller.activity;
  return Boolean(activity && activity.until > now);
}

/**
 * The highest-priority state across every Space, for the menu and the tray.
 * @template {Pick<ComputerController, "key" | "status" | "phase" | "activity">} T
 * @param {Iterable<T>} controllers
 * @param {{
 *   now?: number,
 *   useName?: (controller: T) => string,
 *   isOnline?: (controller: T) => boolean,
 * }} [options]
 */
function aggregateComputerStatus(
  controllers,
  {
    now = Date.now(),
    useName = (controller) =>
      controller.key === "local" ? "your Local Space" : controller.key || "a Space",
    isOnline = controllerOnline,
  } = {},
) {
  const list = [...controllers];
  if (list.some((controller) => controller.status === "Controlled remotely")) {
    return "Controlled remotely";
  }
  if (list.some((controller) => controller.status === "Being watched remotely")) {
    return "Being watched remotely";
  }
  const working = list.filter(
    (controller) => controller.status === "Online" && controllerInUse(controller, now),
  );
  if (working.length > 0) {
    const names = [...new Set(working.map(useName))];
    return `In use by ${names.join(", ")}`;
  }
  if (list.some((controller) => controller.status === "Needs update")) {
    return "Needs update";
  }
  if (list.some((controller) => controller.status === "Space needs update")) {
    return "Space needs update";
  }
  if (list.some((controller) => controller.status === "Update available")) {
    return "Update available";
  }
  const online = list.filter(isOnline).length;
  if (online > 0) return online === 1 ? "Online" : `Online (${online} Spaces)`;
  if (list.some((controller) => controller.phase === "pairing")) return "Pairing";
  return "Offline";
}

/**
 * Aggregates driver installation state across every Space controller.
 * @param {Iterable<Pick<ComputerController, "driverState">>} controllers
 * @returns {"installed" | "installing" | "unavailable" | undefined}
 */
function aggregateDriverState(controllers) {
  const states = [...controllers].map((controller) => controller.driverState);
  if (states.includes("installing")) return "installing";
  if (states.includes("unavailable")) return "unavailable";
  if (states.includes("installed")) return "installed";
  return undefined;
}

/**
 * A Local Computer start failure the Space page may show.
 *
 * The reason is fixed wording: a raw error can carry a cookie, a ticket, or a
 * local path, and this text crosses into the page.
 *
 * @param {string} message
 * @param {boolean} [paired] Whether a pairing was already written before this
 *   failure, so the page must not treat the token as rejected.
 * @param {(value: unknown) => string} [redactText]
 * @returns {{ ok: false, message: string, paired?: boolean }}
 */
function localStartFailure(message, paired = false, redactText = defaultRedactText) {
  return {
    ok: false,
    message: redactText(message),
    ...(paired ? { paired: true } : {}),
  };
}

/**
 * The daemon-start reason the page may show, distinguishing the one failure a
 * User can act on from the ones only the log can explain.
 * @param {unknown} error
 * @param {(value: unknown) => string} [redactText]
 */
function daemonStartFailure(error, redactText = defaultRedactText) {
  if (
    /** @type {{ message?: string }} */ (error)?.message ===
    "its working directory overlaps another Space's"
  ) {
    return localStartFailure(
      "This computer's working directory overlaps another Space's.",
      true,
      redactText,
    );
  }
  return localStartFailure("The Local Computer could not start.", true, redactText);
}

/**
 * Queues one managed office install (the runtime or the document engine) as
 * its own non-blocking chain on `ctx.officeTask`.
 *
 * Pairing and daemon startup never await it, and the app control driver
 * install task is not extended by it. A failed install only logs and leaves
 * any existing installation alone. Once a new installation is published, every
 * live Local Computer daemon is asked to restart so its next Hello advertises
 * the managed tools; a daemon running an Action or being watched waits until
 * it is idle instead of interrupting the work. The runtime and the engine share
 * one chain, so a slow engine download never runs beside a runtime install.
 * @param {{ ctx: ShellContext, app: import("electron").App, path: typeof import("node:path"), process: NodeJS.Process, ensure: typeof import("./office-runtime").ensureOfficeRuntime | typeof import("./office-engine").ensureOfficeEngine, manifest: string, directory?: string, resourcesDirectory?: string, failure?: string }} deps
 */
function createOfficeRuntimeScheduler({
  ctx,
  app,
  path,
  process: proc,
  ensure,
  manifest,
  directory = "office-runtime",
  resourcesDirectory = "",
  failure = "could not prepare the managed office runtime:",
}) {
  if (!ctx.officeTask) ctx.officeTask = Promise.resolve();
  if (!Number.isFinite(ctx.officeTasksRunning)) ctx.officeTasksRunning = 0;
  let abort = new AbortController();
  const cancel = () => {
    abort.abort();
    abort = new AbortController();
  };
  function schedule() {
    if (ctx.quitting) return;
    ctx.markLocalServiceStarted?.();
    ctx.officeTasksRunning += 1;
    const signal = abort.signal;
    const previous = ctx.officeTask;
    const run = async () => {
      try {
        if (ctx.quitting || signal.aborted) return;
        const manifestPath = app.isPackaged
          ? path.join(
              proc.resourcesPath,
              ...resourcesDirectory.split("/").filter(Boolean),
              manifest,
            )
          : path.join(ctx.REPO_ROOT, "eng", directory, manifest);
        /** @type {any} */
        const locale = ctx.systemLocale?.();
        /** @type {any} */
        const timeZone = ctx.preferencesView?.()?.systemTimeZone ?? undefined;
        const result = await ensure({
          manifestPath,
          env: proc.env,
          ...(locale === undefined ? {} : { locale }),
          ...(timeZone === undefined ? {} : { timeZone }),
          signal,
          log: /** @type {(...args: unknown[]) => void} */ ((...args) => ctx.log(...args)),
        });
        if (result?.changed !== true) return;
        for (const controller of ctx.computerControllers.values()) {
          if (ctx.controllerDaemonLive(controller)) {
            ctx.restartControllerDaemon(controller, { deferIfBusy: true });
          }
        }
      } catch (error) {
        if (!signal.aborted && !ctx.quitting) {
          ctx.log(failure, errorMessage(error));
        }
      } finally {
        ctx.officeTasksRunning -= 1;
      }
    };
    const task = previous.then(run, run);
    ctx.officeTask = task;
  }
  return { schedule, cancel };
}

/**
 * The managed document engine rides the runtime's chain; its manifest ships
 * under `resources/office-engine/` so it never collides with the runtime's own
 * `manifest-v1.json`.
 * @param {Parameters<typeof createOfficeRuntimeScheduler>[0]} deps
 */
function createOfficeEngineScheduler(deps) {
  return createOfficeRuntimeScheduler({
    ...deps,
    directory: "office-engine",
    resourcesDirectory: "office-engine",
    failure: "could not prepare the managed office engine:",
  });
}

/**
 * The shared shell every domain module reads and writes: configuration, live
 * state, and the functions the modules call by name. The composition root
 * assembles it from this file and the module exports.
 * @typedef {import("./shell-context").ShellContext} ShellContext
 */

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createComputer({ ctx, electron, lib }) {
  const { app, dialog, session } = electron;
  const {
    AbortController,
    ACTION_TARGET,
    CREDENTIAL_REJECTED,
    MANIFEST,
    OFFICE_RUNTIME_MANIFEST,
    STATUS_TARGET,
    URL,
    applyPairing,
    clearTimeout,
    cliInvocation,
    ensureAgentDesktop,
    ensureOfficeRuntime,
    fetch,
    findPairing,
    fs,
    localComputerActionPhase,
    localComputerConnectFailure,
    localComputerDesktopUpdate,
    localComputerStatus,
    logs,
    machineName,
    pairingWorkspace,
    path,
    pathsOverlap,
    pollRemotePairing,
    process,
    randomSecret,
    readPairings,
    redactLocalComputerLogLine,
    readline,
    refreshPairing,
    removePairing,
    selection,
    sendSpaceRequest,
    setTimeout,
    spaceKey,
    spawn,
    startRemotePairing,
    stopComputerDaemon,
  } = lib;
  const officeRuntime = createOfficeRuntimeScheduler({
    ctx,
    app,
    path,
    process,
    ensure: ensureOfficeRuntime,
    manifest: OFFICE_RUNTIME_MANIFEST,
  });
  // The document engine shares the runtime's chain and switch. Its installer
  // is injected by main.js like the runtime's; a caller that injects none
  // simply never schedules it.
  const { ensureOfficeEngine } = lib;
  const officeEngine = ensureOfficeEngine
    ? createOfficeEngineScheduler({
        ctx,
        app,
        path,
        process,
        ensure: ensureOfficeEngine,
        manifest: OFFICE_ENGINE_MANIFEST,
      })
    : undefined;
  /** Queues the runtime install and then the engine install behind it. */
  function scheduleOfficeInstalls() {
    officeRuntime.schedule();
    officeEngine?.schedule();
  }
  /** Cancels the in-flight runtime and engine installs with fresh signals. */
  function cancelOfficeInstalls() {
    officeRuntime.cancel();
    officeEngine?.cancel();
  }
  function resumeLocalComputer() {
    const controller = ctx.computerController(selection.LOCAL_KEY);
    if (controller.watcher || controller.daemon) return;
    if (!ctx.localOrigin || !ctx.localListening) return;
    ctx.watchForLocalLogin(ctx.localOrigin);
  }

  /** Shows one deployment root outside the saved Space list and view cap.
   * @param {string} key
   */
  async function forgetComputerController(key) {
    ctx.removingSpaces.add(key);
    const controller = ctx.computerController(key);
    try {
      await ctx.stopController(controller, { force: true });
      await ctx.forgetOwnedPairing(controller, key);
      ctx.computerControllers.delete(key);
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
   * Clears the cookies one Space holds, keeping the deployment root session.
   *
   * Resolves `false` when the cookie store could not be read or cleared.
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

  /** The window that counts a finished Action as current work, outside the shell. */
  const DEFAULT_REMOTE_ACTION_ACTIVE_MS = 5_000;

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
   * Counts one finished remote Action as current work for a short window.
   *
   * The managed daemon reports an Action when it finishes, never when it starts,
   * so the menu can only follow the Action stream: a Run's burst of short
   * Actions keeps the state on continuously, while one long Action appears when
   * it ends. The window is short enough that the Space's plain status returns
   * once the work stops.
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
   *
   * A watched or controlled screen is a stronger, already explicit remote
   * session, so it keeps its own wording. Remote work is named while the Space
   * is otherwise idle.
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
   *
   * `preservePairingRequest` is only for the explicit repair path, which stops
   * an old daemon while its own consent request must stay live; Quit, Remove,
   * and every other caller still cancel a waiting pairing.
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
   *
   * A pure Hosted Space user needs this too: pairing is the first time this
   * machine can be asked to control an application. Installs share one queue so
   * two Spaces cannot replace the same driver directory at once.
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

  /**
   * @param {string} origin
   */
  function sessionCookieName(origin) {
    const url = new URL(origin);
    if (url.protocol !== "http:" || !/^neha-[^.]+\.localhost$/.test(url.hostname)) {
      throw new Error(`${origin} is not a local Space origin`);
    }
    return "neha_host";
  }

  /**
   * @param {number} ms
   * @param {AbortSignal} signal
   */
  function wait(ms, signal) {
    return /** @type {Promise<void>} */ (
      new Promise((resolve, reject) => {
        if (signal.aborted) {
          reject(new Error("aborted"));
          return;
        }
        const onAbort = () => {
          clearTimeout(timer);
          reject(new Error("aborted"));
        };
        const timer = setTimeout(() => {
          signal.removeEventListener("abort", onAbort);
          resolve();
        }, ms);
        signal.addEventListener("abort", onAbort, { once: true });
      })
    );
  }

  /**
   * @param {string} origin
   */
  function watchForLocalLogin(origin) {
    const controller = ctx.computerController(selection.LOCAL_KEY);
    if (controller.watcher || controller.credentialRejected) return;
    const cookieName = ctx.sessionCookieName(origin);
    const watcher = new AbortController();
    controller.watcher = watcher;
    ctx.markLocalServiceStarted();
    ctx.installDriver(controller);
    void (async () => {
      try {
        const rejectedCookies = new Set();
        let lastCookieValue = null;
        let unavailableRetries = 0;
        while (!watcher.signal.aborted) {
          const cookies = await session.defaultSession.cookies.get({ url: origin });
          const cookie = cookies.find(
            (/** @type {{ name?: string, value?: string }} */ item) =>
              item.name === cookieName && item.value && !rejectedCookies.has(item.value),
          );
          if (cookie) {
            if (watcher.signal.aborted) return;
            if (cookie.value !== lastCookieValue) {
              lastCookieValue = cookie.value;
              unavailableRetries = 0;
            }
            const result = await ctx.startLocalComputer(controller, origin, cookie, watcher.signal);
            if (watcher.signal.aborted) return;
            if (result.ok) {
              // A spawned daemon is not Connected: the page learns that from the
              // daemon's own `computer.connected` report through the stderr
              // reader, which is the same signal `localComputerStatusForPage`
              // reads. Ending the watcher here is enough.
              return;
            }
            if (result.status === 401) {
              // Chromium can still hold an expired cookie before sign-in; wait
              // for a fresh session cookie instead of giving up on this start.
              rejectedCookies.add(cookie.value);
              unavailableRetries = 0;
            } else if (result.status === 503) {
              if (unavailableRetries < 10) {
                unavailableRetries += 1;
              } else {
                // Before one-step setup creates the default Space, an old cookie
                // left in Chromium receives 503. Retire that cookie value instead
                // of ending the watcher so the post-setup cookie still pairs.
                ctx.log("the Local Space is not ready for the saved session; waiting for sign-in");
                rejectedCookies.add(cookie.value);
                unavailableRetries = 0;
              }
            } else {
              // The page offers a retry; it needs the reason instead of a silent
              // stop after the automatic attempt.
              ctx.emitComputerState(controller, "failed", result.message);
              return;
            }
          }
          await ctx.wait(500, watcher.signal);
        }
      } catch (error) {
        if (!watcher.signal.aborted) {
          ctx.log(
            "the Local Computer could not start; Chat is still available:",
            errorMessage(error),
          );
          ctx.emitComputerState(
            controller,
            "failed",
            logs.redactText("The Local Computer could not start. Chat is still available."),
          );
        }
      } finally {
        if (controller.watcher === watcher) controller.watcher = undefined;
        ctx.installMenu();
      }
    })();
  }

  /**
   * @param {string} origin
   * @param {Cookie} cookie
   * @param {AbortSignal} signal
   */
  async function requestTicket(origin, cookie, signal) {
    // The unified Local Host cookie is scoped to the browser host, while this
    // trusted main-process request connects to loopback while preserving that
    // Host. Send its token the way the CLI does, so no redirect can strip it.
    const response = await sendSpaceRequest(origin, {
      method: "POST",
      path: spaceEndpoints.computerTicket,
      headers: { authorization: `Bearer ${cookie.value}` },
      body: "",
      signal,
    });
    if (response.status < 200 || response.status >= 300) {
      const error = /** @type {Error & { status?: number }} */ (
        new Error(`the Space did not issue a Local Computer ticket (${response.status})`)
      );
      error.status = response.status;
      throw error;
    }
    const body = JSON.parse(response.body);
    if (typeof body?.ticket !== "string" || body.ticket.length === 0) {
      throw new Error("the Space returned no Local Computer ticket");
    }
    return body.ticket;
  }

  /**
   * @param {string} origin
   * @param {string} ticket
   */
  async function writeTicketFile(origin, ticket) {
    const file =
      ctx.ticketFileFor(origin) || path.join(ctx.computerHome(), "local-computer.ticket");
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, JSON.stringify({ ticket, url: origin }), { mode: 0o600 });
    try {
      fs.chmodSync(file, 0o600);
    } catch {}
    return file;
  }

  /**
   * @param {ComputerController} controller
   * @param {string} spaceUrl
   * @param {string} ticketFile
   * @param {AbortSignal} signal
   */
  async function runPairing(controller, spaceUrl, ticketFile, signal) {
    if (signal.aborted) return false;
    // A saved pairing for this Space already names the Workspace the User
    // chose; pairing again must not move Bots to the default because the
    // controller cached that default before the Space was paired.
    const workspace = ctx.computerWorkspaceFor(controller);
    fs.mkdirSync(ctx.computerHome(), { recursive: true });
    const args = [
      "computer",
      "pair",
      "--yes",
      "--space",
      spaceUrl,
      "--ticket-file",
      ticketFile,
      "--working-dir",
      workspace,
    ];
    const invocation = cliInvocation(ctx.binaryPath(), args);
    const child = spawn(invocation.command, invocation.args, {
      env: { ...ctx.computerEnv(), ...invocation.env },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    controller.pairing = child;
    ctx.markLocalServiceStarted();
    const abort = () => ctx.killTree(child);
    signal.addEventListener("abort", abort, { once: true });
    child.stdout.on("data", (/** @type {Buffer | string} */ chunk) =>
      process.stdout.write(`[pair] ${chunk}`),
    );
    child.stderr.on("data", (/** @type {Buffer | string} */ chunk) => {
      process.stderr.write(`[pair:err] ${chunk}`);
      ctx.desktopLog.scope("pair").error(String(chunk).trimEnd());
    });
    try {
      const code = await new Promise((resolve) => {
        child.once("error", () => resolve(1));
        child.once("exit", (/** @type {number | null} */ value) => resolve?.(value ?? 1));
      });
      return !signal.aborted && code === 0;
    } finally {
      signal.removeEventListener("abort", abort);
      if (controller.pairing === child) controller.pairing = undefined;
    }
  }

  /**
   * @param {string} message
   * @param {boolean} [paired]
   */
  function shellLocalStartFailure(message, paired = false) {
    return localStartFailure(message, paired, logs.redactText);
  }

  /**
   * Starts the Local Space's Local Computer after its session signs in.
   *
   * A pairing that belongs to this Local Space is refreshed to the origin this
   * restart serves before the daemon starts: the random port changes, the stable
   * `http://neha-<hash>.localhost` key does not. Only when no pairing exists is a
   * ticket requested and the CLI asked to pair; `startLocalComputer` never
   * trusts "the file is valid JSON" as proof that it names this Space.
   *
   * Resolves a result instead of throwing: the page that asked for the start
   * shows the reason when it fails, and a login watcher retries the statuses it
   * knows are transient. `status` is the Space's HTTP answer for a refused ticket;
   * it is the only field the page does not see.
   *
   * `rePair` asks for a fresh ticket even when a pairing is saved. Only the page's
   * explicit repair passes it: a saved token can have been rotated or revoked,
   * and reusing it would fail the same way forever. The Space reuses the Computer
   * the new ticket names.
   *
   * @returns {Promise<{ ok: true } | { ok: false, message: string, status?: number }>}
   * @param {ComputerController} controller
   * @param {string} origin
   * @param {Cookie} cookie
   * @param {AbortSignal} signal
   * @param {{ rePair?: boolean }} [options]
   */
  async function startLocalComputer(controller, origin, cookie, signal, { rePair = false } = {}) {
    if (signal.aborted) return shellLocalStartFailure("The Local Computer start was cancelled.");
    let paired = false;
    if (!rePair) {
      try {
        paired = ctx.pairingFor(controller) !== null;
      } catch (error) {
        ctx.log(
          "the saved Local Computer pairing is unreadable; not starting:",
          errorMessage(error),
        );
        return shellLocalStartFailure("The saved Local Computer pairing could not be read.");
      }
    }
    if (paired) {
      const key = spaceKey(origin);
      if (key === null) return shellLocalStartFailure("The Local Space address is not usable.");
      try {
        await refreshPairing(ctx.binaryPath(), controller.home, key, origin);
      } catch (error) {
        ctx.log(
          "the saved Local Computer pairing could not follow this start:",
          errorMessage(error),
        );
        return shellLocalStartFailure("The saved Local Computer pairing could not be updated.");
      }
    }
    if (!paired) {
      // Pass the canonical `*.localhost` origin: `sendSpaceRequest` connects to
      // loopback directly (avoiding Windows Node DNS issues) while sending the
      // canonical Host header the unified Host router expects instead of 307.
      let ticket;
      try {
        ticket = await ctx.requestTicket(origin, cookie, signal);
      } catch (error) {
        if (signal.aborted) {
          return shellLocalStartFailure("The Local Computer start was cancelled.");
        }
        const status =
          typeof (/** @type {{ status?: unknown }} */ (error)?.status) === "number"
            ? /** @type {{ status: number }} */ (error).status
            : undefined;
        ctx.log("the Local Space did not issue a Local Computer ticket:", errorMessage(error));
        return {
          ...shellLocalStartFailure(
            status === undefined
              ? "The Local Space did not issue a Local Computer ticket."
              : `The Local Space did not issue a Local Computer ticket (${status}).`,
          ),
          ...(status === undefined ? {} : { status }),
        };
      }
      if (signal.aborted) return shellLocalStartFailure("The Local Computer start was cancelled.");
      let file;
      try {
        file = await ctx.writeTicketFile(origin, ticket);
      } catch (error) {
        ctx.log("the Local Computer ticket could not be saved:", errorMessage(error));
        return shellLocalStartFailure("The Local Computer pairing could not be prepared.");
      }
      try {
        if (!(await ctx.runPairing(controller, origin, file, signal))) {
          if (!signal.aborted)
            ctx.log("the Local Computer could not pair; Chat is still available");
          return shellLocalStartFailure(
            signal.aborted
              ? "The Local Computer start was cancelled."
              : "This computer could not pair with the Local Space.",
          );
        }
      } catch (error) {
        ctx.log("the Local Computer pairing command failed:", errorMessage(error));
        return shellLocalStartFailure("This computer could not pair with the Local Space.");
      }
      // The CLI is the writer: re-read its result before trusting the pairing.
      try {
        const saved = ctx.pairingFor(controller);
        if (saved === null) {
          ctx.log("the Local Computer pairing was not saved; Chat is still available");
          return shellLocalStartFailure("The Local Computer pairing was not saved.");
        }
        paired = true;
      } catch (error) {
        ctx.log(
          "the saved Local Computer pairing is unreadable after pairing:",
          errorMessage(error),
        );
        return shellLocalStartFailure("The Local Computer pairing could not be read back.");
      }
    }
    if (signal.aborted) return shellLocalStartFailure("The Local Computer start was cancelled.");
    try {
      await ctx.startControllerDaemon(controller, origin);
    } catch (error) {
      ctx.log("the Local Computer could not start:", errorMessage(error));
      return daemonStartFailure(error, logs.redactText);
    }
    return { ok: true };
  }

  /**
   * Starts this machine's Local Computer on demand from the Local Space page.
   *
   * The page is already signed in, and the Local Space pairs this machine with
   * the ticket its own session cookie buys, so no pairing code and no command
   * line are involved. A saved pairing is reused while it is still trusted; only
   * a pairing the Space refused is replaced, and only because the click is the
   * User's explicit consent to repair this machine.
   * @param {string} origin
   * @param {Cookie} cookie
   */
  async function retryLocalComputer(origin, cookie) {
    const controller = ctx.computerController(selection.LOCAL_KEY);
    if (controller.retrying || controller.pairing) {
      return shellLocalStartFailure("This computer is already connecting to the Local Space.");
    }
    if (spaceKey(origin) === null)
      return shellLocalStartFailure("The Local Space address is not usable.");
    if (
      ctx.controllerDaemonLive(controller) &&
      !controller.credentialRejected &&
      ctx.controllerOnline(controller)
    ) {
      // Only a daemon that already reported its connection is the answer the
      // page asked for. A live but offline daemon is restarted below with a new
      // bounded wait, so every retry has a reachable terminal state.
      ctx.emitComputerState(controller, "connected");
      return { ok: true };
    }
    // A valid saved pairing is reused. Forcing a new ticket would replace a
    // non-default Local Computer and leave its Bots on the old record.
    const rePair = controller.credentialRejected;
    controller.retrying = true;
    // The login watcher would start the saved pairing from the same cookie; this
    // explicit attempt takes the controller so the two cannot run at once.
    if (controller.watcher) {
      const watcher = controller.watcher;
      controller.watcher = undefined;
      watcher.abort();
    }
    /** @type {AbortController | null} */
    let attempt = null;
    try {
      // A daemon that still runs with a rejected token cannot be paired again
      // underneath it: stop it so one daemon owns this controller.
      if (ctx.controllerDaemonLive(controller)) {
        await ctx.stopController(controller, { force: true });
      }
      // The stop above increments the generation. A second Stop that arrived
      // while it ran must end this attempt, not be overwritten by it.
      const generation = controller.generation;
      controller.lastFailure = null;
      const controllerAttempt = new AbortController();
      attempt = controllerAttempt;
      controller.watcher = controllerAttempt;
      ctx.markLocalServiceStarted();
      const result = await ctx.startLocalComputer(
        controller,
        origin,
        cookie,
        controllerAttempt.signal,
        {
          rePair,
        },
      );
      // A Stop or a quit aborts this attempt; the page stops waiting without
      // reporting a failure the User did not cause.
      if (controllerAttempt.signal.aborted) return { ok: false, cancelled: true };
      if (controller.generation !== generation) {
        // The attempt was superseded while it ran (a quit, an app update, or a
        // replacement attempt): it owns no daemon that may survive it.
        if (ctx.controllerDaemonLive(controller)) {
          await ctx.stopController(controller, { force: true });
        }
        return { ok: false, cancelled: true };
      }
      if (!result.ok) {
        // A daemon-start failure after a written pairing clears the rejected
        // state; a failure before that keeps it so the next retry re-pairs.
        if (result.paired) controller.credentialRejected = false;
        ctx.emitComputerState(controller, "failed", result.message);
        return result;
      }
      controller.credentialRejected = false;
      // A spawned daemon is not Connected: the daemon's own `computer.connected`
      // report turns the page Connected, exactly as the status answer does.
      return { ok: true };
    } finally {
      controller.retrying = false;
      if (attempt !== null && controller.watcher === attempt) controller.watcher = undefined;
      ctx.installMenu();
    }
  }

  /**
   * Restarts a paired Hosted Space's Local Computer daemon without creating a
   * duplicate Computer record. Returns `{ ok: false, needsRePair: true }` when
   * no valid saved pairing exists or the Space rejected its token.
   * @param {string} key
   */
  async function retryRemoteComputer(key) {
    if (key === null || key === undefined || key === selection.LOCAL_KEY) {
      return { ok: false, message: "This page is not a remote Space." };
    }
    const controller = ctx.computerController(key);
    const origin = ctx.spaceOriginFor(key);
    if (origin === null) return { ok: false, message: "That Space has no address." };
    if (
      controller.retrying ||
      controller.pairing ||
      controller.connect ||
      controller.pairingRequest
    ) {
      return { ok: false, message: "This computer is already connecting to this Space." };
    }
    if (
      ctx.controllerDaemonLive(controller) &&
      !controller.credentialRejected &&
      ctx.controllerOnline(controller)
    ) {
      ctx.emitComputerState(controller, "connected");
      return { ok: true };
    }
    const state = ctx.pairingState(controller);
    if (state.error !== null || controller.credentialRejected) {
      return {
        ok: false,
        needsRePair: true,
        message: credentialRejectedMessage(key),
      };
    }
    if (!state.paired) {
      return {
        ok: false,
        needsRePair: true,
        message: "This computer is not paired with this Space.",
      };
    }
    controller.retrying = true;
    try {
      if (ctx.controllerDaemonLive(controller)) {
        await ctx.stopController(controller, { force: true });
      }
      if (
        ctx.quitting ||
        ctx.computerControllers.get(key) !== controller ||
        ctx.spaceOriginFor(key) === null
      ) {
        return { ok: false, cancelled: true };
      }
      const afterStop = ctx.pairingState(controller);
      if (afterStop.error !== null || controller.credentialRejected) {
        return { ok: false, needsRePair: true, message: credentialRejectedMessage(key) };
      }
      if (!afterStop.paired) {
        return {
          ok: false,
          needsRePair: true,
          message: "This computer is not paired with this Space.",
        };
      }
      const generation = controller.generation;
      controller.lastFailure = null;
      controller.reportConnectFailure = true;
      cancelControllerRestart(controller);
      scheduleOfficeInstalls();
      try {
        await ctx.startControllerDaemon(controller, origin);
      } catch (error) {
        controller.reportConnectFailure = false;
        if (controller.generation !== generation) {
          if (ctx.controllerDaemonLive(controller)) {
            await ctx.stopController(controller, { force: true });
          }
          return { ok: false, cancelled: true };
        }
        const failure = daemonStartFailure(error).message;
        controller.lastFailure = failure;
        ctx.emitComputerState(controller, "failed", failure);
        return { ok: false, message: failure };
      }
      if (controller.generation !== generation) {
        controller.reportConnectFailure = false;
        if (ctx.controllerDaemonLive(controller)) {
          await ctx.stopController(controller, { force: true });
        }
        return { ok: false, cancelled: true };
      }
      return { ok: true };
    } finally {
      controller.retrying = false;
      ctx.installMenu();
    }
  }

  /**
   * The Local Space page's view of this machine's own Computer.
   *
   * A saved pairing is not connectivity: the daemon may be stopped, still
   * starting, or refused by the Space. `online` therefore needs both a live
   * daemon and its own `computer.connected` status, and the last failure stays
   * readable after the event so a page that opens later can explain it.
   */
  /**
   * Hands a Space-triggered update to the shell's updater and reports how it
   * ended. The request is logged by id only: its ticket is a download credential.
   * @param {NonNullable<ReturnType<typeof localComputerDesktopUpdate>>} request
   */
  function forwardDesktopUpdate(request) {
    const updater = ctx.desktopUpdater;
    if (typeof updater?.applySpaceUpdate !== "function") {
      ctx.log("the Space asked for a Desktop update but the updater is unavailable");
      return;
    }
    const surfaceFailure = (/** @type {string} */ detail) => {
      const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
      if (typeof ctx.showMessageDialog === "function") {
        void ctx.showMessageDialog({
          type: "error",
          buttons: [copy.ok],
          defaultId: 0,
          cancelId: 0,
          noLink: true,
          message: copy.updateFailedTitle,
          detail: detail || copy.updateFailedMessage,
        });
      } else if (typeof dialog?.showErrorBox === "function") {
        dialog.showErrorBox(copy.updateFailedTitle, detail || copy.updateFailedMessage);
      }
    };
    // The request is logged by id only: its ticket is a download credential.
    ctx.log(`the Space asked the Desktop shell to install update ${request.request_id}`);
    Promise.resolve()
      .then(() => updater.applySpaceUpdate(request))
      .then((result) => {
        if (!result?.ok) {
          ctx.log(
            "the Space-triggered update did not finish:",
            result?.message ?? result?.error ?? "",
          );
          if (
            result?.status === "checking" ||
            result?.status === "downloading" ||
            result?.status === "installing"
          ) {
            return;
          }
          const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
          const detail =
            result?.supported === false
              ? copy.updateUnsupportedMessage(result.reason, result.message)
              : copy.updateFailedMessage;
          surfaceFailure(detail);
        }
      })
      .catch((/** @type {unknown} */ error) => {
        ctx.log("the Space-triggered update failed:", errorMessage(error));
        const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
        surfaceFailure(copy.updateFailedMessage);
      });
  }

  function localComputerStatusForPage() {
    const controller = ctx.computerController(selection.LOCAL_KEY);
    let paired = false;
    try {
      paired = ctx.pairingFor(controller) !== null;
    } catch {
      // An unreadable table is not a confirmed pairing.
      paired = false;
    }
    return {
      paired,
      online: ctx.controllerDaemonLive(controller) && ctx.controllerOnline(controller),
      phase: controller.phase,
      message: controller.lastFailure ?? null,
    };
  }

  /** Whether one Workspace would expose another Space's Bot folders to this one.
   * @param {ComputerController} controller
   * @param {string} workspace
   */
  function workspaceConflict(controller, workspace) {
    if (pathsOverlap(workspace, ctx.computerHome())) return true;
    let saved = [];
    try {
      saved = readPairings(ctx.binaryPath(), controller.configFile).spaces;
    } catch {
      // An unreadable table cannot prove the roots are disjoint.
      return true;
    }
    const key = ctx.pairingKeyFor(controller);
    for (const record of saved) {
      if (record.space_key === key) continue;
      if (pathsOverlap(workspace, record.workspace)) return true;
    }
    for (const other of ctx.computerControllers.values()) {
      if (other === controller) continue;
      // Only a paired or running controller owns its Workspace. An idle Space
      // that was never paired must not block a legal directory.
      let owned = ctx.controllerDaemonLive(other);
      if (!owned) {
        try {
          owned = ctx.pairingFor(other) !== null;
        } catch {
          return true;
        }
      }
      if (!owned) continue;
      if (pathsOverlap(workspace, ctx.computerWorkspaceFor(other))) return true;
    }
    return false;
  }

  /**
   * Starts one controller's daemon.
   *
   * The returned promise resolves on the child's `spawn` event and rejects when
   * the process could not start. The close handler is the only owner that clears
   * `controller.daemon`, so a driver-install restart can be requested without
   * racing an earlier listener that already dropped the handle.
   * @param {ComputerController} controller
   * @param {string} spaceUrl
   */
  async function startControllerDaemon(controller, spaceUrl) {
    const key = spaceKey(spaceUrl);
    if (key === null) throw new Error("the Space address is not usable");
    // A saved pairing owns its Workspace: the daemon reads computer.json itself
    // and reports an unmounted drive when it tries to use it. This shell must
    // not create the directory or pass a redundant --working-dir.
    const saved = ctx.pairingFor(controller);
    const workspace = saved === null ? ctx.computerWorkspaceFor(controller) : saved.workspace;
    if (ctx.workspaceConflict(controller, workspace)) {
      throw new Error("its working directory overlaps another Space's");
    }
    const args = ["computer", "run", "--space", key];
    if (saved === null) {
      // A pairing not written yet (a fresh default) is validated and created
      // here inside this promise; a saved pairing leaves that to the daemon.
      const unavailable = ctx.workspaceMountProblem?.(workspace) ?? null;
      if (unavailable !== null) throw new Error(unavailable);
      fs.mkdirSync(workspace, { recursive: true });
      args.push("--working-dir", workspace);
    }
    const invocation = cliInvocation(ctx.binaryPath(), args);
    const child = spawn(invocation.command, invocation.args, {
      env: {
        ...ctx.computerEnv(),
        NEHA_DESKTOP_PID: String(process.pid),
        NEHA_DESKTOP_MANAGED: "1",
        NEHA_DESKTOP_SPACE_URL: spaceUrl,
        NEHA_DESKTOP_STOP_ON_EOF: "1",
        NEHA_LOG_FORMAT: "json",
        NEHA_LOG: `${process.env.NEHA_LOG ?? "info"},${STATUS_TARGET}=debug,${ACTION_TARGET}=debug`,
        ...invocation.env,
      },
      // Give the managed daemon its own Unix process group for forced teardown.
      detached: process.platform !== "win32",
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    controller.daemon = child;
    controller.phase = "starting";
    controller.status = "Offline";
    controller.pendingRestart = false;
    cancelIdleRestart(controller);
    // A deliberate stop (Quit, update, removal, or the page's retry) bumps the
    // generation, so this child's close is not treated as a crash to restart.
    const startedGeneration = controller.generation;
    ctx.markLocalServiceStarted();
    let started = false;
    /** @type {ReturnType<typeof setTimeout> | null} */
    let connectTimer = null;
    /** @type {((value: any) => void) | undefined} */
    let resolve;
    /** @type {((reason?: any) => void) | undefined} */
    let reject;
    const promise = new Promise((resolvePromise, rejectPromise) => {
      resolve = resolvePromise;
      reject = rejectPromise;
    });
    const connectTimeout =
      Number.isFinite(ctx.COMPUTER_CONNECT_TIMEOUT_MS) && ctx.COMPUTER_CONNECT_TIMEOUT_MS > 0
        ? ctx.COMPUTER_CONNECT_TIMEOUT_MS
        : 20_000;
    // Spawning is not connecting: a daemon that stalls before its first
    // `computer.connected` is restarted on the bounded backoff instead of
    // sitting offline forever. A refused credential is terminal and stays put.
    connectTimer = setTimeout(() => {
      if (
        controller.daemon !== child ||
        ctx.controllerOnline(controller) ||
        controller.credentialRejected ||
        controllerAwaitingUpdate(controller)
      ) {
        return;
      }
      connectTimer = null;
      ctx.log(
        `the Local Computer for ${ctx.labelFor(controller.key)} did not connect; restarting it`,
      );
      if (controller.reportConnectFailure) {
        controller.reportConnectFailure = false;
        const message = "This computer could not connect to the Space.";
        controller.lastFailure = message;
        ctx.emitComputerState(controller, "failed", message);
      }
      // The close handler below schedules the bounded retry once the old child
      // is gone.
      void stopComputerDaemon(child, { force: true, log: ctx.log });
    }, connectTimeout);
    child.stdin.on("error", (/** @type {unknown} */ error) =>
      ctx.log("the Local Computer stop pipe failed:", errorMessage(error)),
    );
    // The daemon uses stdout as a private control pipe for Desktop update
    // handoffs. Intercept those lines before forwarding ordinary output; the
    // ticket must never reach the terminal or the Desktop log.
    readline.createInterface({ input: child.stdout }).on("line", (/** @type {string} */ line) => {
      if (controller.daemon !== child) return;
      if (typeof localComputerDesktopUpdate === "function") {
        const request = localComputerDesktopUpdate(line);
        if (request) {
          forwardDesktopUpdate(request);
          return;
        }
      }
      process.stdout.write(`[computer] ${redactLocalComputerLogLine(line)}\n`);
    });
    readline.createInterface({ input: child.stderr }).on("line", (/** @type {string} */ line) => {
      const safeLine = redactLocalComputerLogLine(line);
      process.stderr.write(`[computer:err] ${safeLine}\n`);
      ctx.desktopLog.scope("computer").error(safeLine);
      if (controller.daemon !== child) return;
      // A Desktop-managed daemon hands an update the Space asked for to this
      // shell on stdout, never on the stderr log channel. Older records are
      // logged redacted above and are not executed from stderr.
      if (typeof localComputerDesktopUpdate === "function") {
        const request = localComputerDesktopUpdate(line);
        if (request) {
          return;
        }
      }
      const failure = localComputerConnectFailure(line);
      if (failure === CREDENTIAL_REJECTED) {
        noteCredentialRejected(controller);
        return;
      }
      const phase = localComputerActionPhase(line);
      if (phase === "started") {
        noteRemoteActionStart(controller);
        return;
      }
      if (phase === "finished") {
        noteRemoteAction(controller);
        return;
      }
      if (phase === "cancelled") {
        controller.activeActions = Math.max(0, controller.activeActions - 1);
        if (controller.activeActions === 0) {
          clearRemoteAction(controller);
          ctx.installMenu();
          scheduleIdleRestart(controller);
        }
        return;
      }
      const status = localComputerStatus(line);
      if (status) {
        const wasOnline = ctx.controllerOnline(controller);
        ctx.setControllerStatus(controller, status);
        // A daemon that reports an update state is alive and handles its own
        // retry or maintenance loop; stop the first-connect watchdog from
        // restarting it under the short timeout.
        if (controllerAwaitingUpdate(controller) && connectTimer !== null) {
          clearTimeout(connectTimer);
          connectTimer = null;
        }
        // The page's Connected follows the daemon's own report, not its spawn.
        if (!wasOnline && ctx.controllerOnline(controller)) {
          if (connectTimer !== null) {
            clearTimeout(connectTimer);
            connectTimer = null;
          }
          controller.credentialRejected = false;
          controller.restartAttempt = 0;
          controller.reportConnectFailure = false;
          ctx.emitComputerState(controller, "connected");
        }
      }
    });
    const released = () => {
      if (controller.daemon !== child) return false;
      if (connectTimer !== null) {
        clearTimeout(connectTimer);
        connectTimer = null;
      }
      clearRemoteAction(controller);
      controller.activeActions = 0;
      controller.daemon = undefined;
      controller.phase = "offline";
      controller.status = "Offline";
      ctx.installMenu();
      ctx.refreshSpaceLists?.();
      return true;
    };
    child.once("spawn", () => {
      started = true;
      /** @type {(value: any) => void} */ (resolve)(child);
    });
    child.once("error", (/** @type {unknown} */ error) => {
      ctx.log("the Local Computer failed:", errorMessage(error));
      controller.restartRequested = false;
      // A failed spawn sends only "error", with no pid and no "close".
      released();
      /** @type {(reason?: any) => void} */ (reject)(error);
    });
    child.once(
      "close",
      (/** @type {number | null} */ code, /** @type {string | null} */ signal) => {
        const owned = released();
        if (!started) {
          /** @type {(reason?: any) => void} */ (reject)(
            new Error(`the Local Computer exited before it started (${code ?? signal})`),
          );
          return;
        }
        if (!owned) return;
        ctx.log(
          `the Local Computer for ${ctx.labelFor(controller.key)} exited (${code ?? signal})`,
        );
        if (ctx.quitting) return;
        if (startedGeneration !== controller.generation) return;
        // A refused credential already explained itself and waits for an explicit
        // new pairing; nothing may restart the daemon on its own.
        if (controller.credentialRejected) {
          controller.reportConnectFailure = false;
          return;
        }
        if (controller.reportConnectFailure && !controller.restartRequested) {
          controller.reportConnectFailure = false;
          const message = "This computer could not connect to the Space.";
          controller.lastFailure = message;
          ctx.emitComputerState(controller, "failed", message);
        }
        if (controller.restartRequested) {
          controller.restartRequested = false;
          const origin = ctx.spaceOriginFor(controller.key);
          if (origin !== null) {
            void ctx
              .startControllerDaemon(controller, origin)
              .catch((/** @type {unknown} */ restartError) => {
                ctx.log("the Local Computer could not restart:", errorMessage(restartError));
                // A deliberate stop while the replacement was starting wins over
                // the keep-alive: its generation change ends this loop.
                if (startedGeneration === controller.generation)
                  scheduleControllerRestart(controller);
              });
          }
          return;
        }
        // Every other unexpected exit is a crash that comes back on its own.
        if (ctx.computerControllers.get(controller.key) !== controller) return;
        scheduleControllerRestart(controller);
      },
    );
    ctx.installMenu();
    ctx.log(`started the Local Computer for ${ctx.labelFor(controller.key)} at ${workspace}`);
    return promise;
  }

  /** Fire-and-forget start for the shell's automatic keep-alive.
   * @param {ComputerController} controller
   * @param {string} spaceUrl
   */
  function runLocalComputer(controller, spaceUrl) {
    const generation = controller.generation;
    void ctx.startControllerDaemon(controller, spaceUrl).catch((/** @type {unknown} */ error) => {
      ctx.log("the Local Computer could not start:", errorMessage(error));
      if (generation === controller.generation) scheduleControllerRestart(controller);
    });
  }

  /**
   * Pairs this machine with one Hosted Space through a pairing code.
   *
   * The renderer asks for this; it may not name a Space. The main process
   * derives the Space from the sender (or the active Space), shows
   * the native consent dialog before any request leaves the machine, and keeps
   * the generated token and polling secret to itself. Only the one-use code goes
   * back to the Space page, which approves it through its signed-in session.
   */
  /** Whether this controller's pairing table is readable and paired.
   * @param {ComputerController} controller
   */
  function pairingState(controller) {
    try {
      return { paired: ctx.pairingFor(controller) !== null, error: null };
    } catch (error) {
      return { paired: false, error };
    }
  }

  /** Whether work captured before an await still owns this controller.
   * @param {PairingRequest} request
   */
  function requestIsLive(request) {
    return (
      !request.cancelled &&
      ctx.computerControllers.get(request.key) === request.controller &&
      request.controller.generation === request.generation &&
      ctx.spaceOriginFor(request.key) === request.origin
    );
  }

  /**
   * @param {PairingSession} session
   */
  function sessionIsLive(session) {
    const controller = session.controller;
    return (
      ctx.requestIsLive(session.request) &&
      controller.connect === session &&
      controller.generation === session.generation
    );
  }

  /**
   * Tells the Space page the shell's terminal pairing state.
   *
   * The last failure stays on the controller so a page that opens later reads it
   * through `localComputerStatusForPage` instead of having heard the event.
   * @param {ComputerController} controller
   * @param {string} phase
   * @param {string | null} [message]
   */
  function emitComputerState(controller, phase, message = null) {
    if (phase === "failed") {
      controller.lastFailure = typeof message === "string" && message !== "" ? message : null;
    } else if (phase === "connected") {
      controller.lastFailure = null;
    }
    const view = ctx.spaces.get(controller.key)?.view;
    if (!view || view.webContents.isDestroyed()) return;
    view.webContents.send(CHANNELS.localComputerState, {
      phase,
      ...(message === null ? {} : { message }),
    });
  }

  /** The words one refused pairing token shows on a Space page.
   * @param {string} key
   */
  function credentialRejectedMessage(key) {
    if (key === selection.LOCAL_KEY) {
      return "The Local Space refused this computer's pairing. Connect this computer again to repair it.";
    }
    return "The Space refused this computer's pairing. Remove this computer from the Space, then add it again.";
  }

  /**
   * Stops treating this machine as startable after the Space refused its token.
   *
   * The daemon reports the refusal; the shell neither pairs again nor restarts
   * the daemon on its own. Only the page's explicit Add or Local Space connect
   * repairs it, which is what makes a rotated or revoked credential recoverable.
   * @param {ComputerController} controller
   */
  function noteCredentialRejected(controller) {
    if (controller.credentialRejected) return;
    controller.credentialRejected = true;
    controller.pendingRestart = false;
    cancelIdleRestart(controller);
    cancelControllerRestart(controller);
    ctx.log("the Space rejected this computer's saved pairing; waiting for an explicit repair");
    ctx.emitComputerState(controller, "failed", credentialRejectedMessage(controller.key));
    ctx.refreshSpaceLists?.();
  }

  function stalePairing() {
    const error = /** @type {Error & { code: string }} */ (new Error("the pairing was cancelled"));
    error.code = "PAIRING_ABORTED";
    return error;
  }

  /**
   * Ends a pairing the User stopped.
   *
   * Stop, Remove, and a changed Space origin all cancel a wait the page is
   * already showing, so the page hears a terminal state here as it does for a
   * failure: otherwise its button stays on Connecting with nothing left to
   * report.
   * @param {ComputerController} controller
   */
  function pairingCancelled(controller) {
    ctx.emitComputerState(controller, "cancelled");
    return { ok: false, cancelled: true };
  }

  /**
   * @param {string} key
   */
  async function connectLocalComputer(key) {
    if (key === null || key === undefined) {
      return { ok: false, message: "this page is not a Space" };
    }
    if (key === selection.LOCAL_KEY) {
      return {
        ok: false,
        message: "This computer's Local Space pairs from the launcher, not from this button.",
      };
    }
    const controller = ctx.computerController(key);
    const origin = ctx.spaceOriginFor(key);
    if (origin === null) return { ok: false, message: "that Space has no address" };
    const state = ctx.pairingState(controller);
    if (state.error) return { ok: false, message: "this computer's saved pairings are unreadable" };
    if (controller.connect || controller.pairingRequest) {
      return { ok: false, message: "this computer is already connecting to a Space" };
    }
    let workspace;
    try {
      // An explicit Add may be repairing an existing pairing. That Space's saved
      // Workspace stays authoritative for the consent detail and for the record
      // the fresh pairing writes; only a new pairing gets the default.
      workspace = ctx.computerWorkspaceFor(controller);
    } catch {
      return { ok: false, message: "this computer's saved pairings are unreadable" };
    }
    const request = {
      key,
      controller,
      origin,
      generation: controller.generation,
      cancelled: false,
    };
    controller.pairingRequest = request;
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    const answer = await ctx.showMessageDialog({
      type: "question",
      buttons: [copy.cancel, copy.pairConnect],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
      message: copy.pairMessage,
      detail: copy.pairDetail(origin, workspace),
    });
    if (!ctx.requestIsLive(request)) {
      if (controller.pairingRequest === request) controller.pairingRequest = null;
      return { ok: false, cancelled: true };
    }
    if (answer.response !== 1) {
      request.cancelled = true;
      if (controller.pairingRequest === request) controller.pairingRequest = null;
      return { ok: false, cancelled: true };
    }
    // An explicit Add is also the repair path after this Space dropped the
    // machine (Remove here or on another client): a saved pairing record is not
    // consent to keep using a token the Space no longer accepts. Stop the old
    // daemon and any waiting automatic restart before a fresh pairing replaces
    // the record. Automatic startup only reuses saved pairings and never runs
    // this path.
    cancelControllerRestart(controller);
    if (ctx.controllerDaemonLive(controller)) {
      await ctx.stopController(controller, { force: true, preservePairingRequest: true });
      request.generation = controller.generation;
      if (!ctx.requestIsLive(request)) {
        if (controller.pairingRequest === request) controller.pairingRequest = null;
        return { ok: false, cancelled: true };
      }
    }
    try {
      const started = await ctx.beginLocalComputerPairing(controller, origin, request);
      return { ok: true, code: started.code, expiresIn: started.expiresIn };
    } catch (error) {
      if (/** @type {{ code?: string }} */ (error)?.code === "PAIRING_ABORTED") {
        return { ok: false, cancelled: true };
      }
      ctx.emitComputerState(controller, "failed");
      return { ok: false, message: "this computer could not be paired" };
    } finally {
      if (controller.pairingRequest === request) controller.pairingRequest = null;
    }
  }

  /** Starts the pairing request and resolves once the code exists.
   * @param {ComputerController} controller
   * @param {string} origin
   * @param {PairingRequest} request
   */
  async function beginLocalComputerPairing(controller, origin, request) {
    const key = spaceKey(origin);
    if (key === null) throw new Error("the Space address is not usable");
    // A repair keeps the Workspace the pairing table already saved for this
    // Space; a new pairing gets the default.
    const workspace = ctx.computerWorkspaceFor(controller);
    if (!ctx.requestIsLive(request)) throw ctx.stalePairing();
    if (ctx.workspaceConflict(controller, workspace)) {
      throw new Error("this Space's working directory would overlap another Space's");
    }
    // Check the Workspace and its mount point before creating anything; a
    // disconnected drive must not get a ghost directory.
    const unavailable = ctx.workspaceMountProblem?.(workspace) ?? null;
    if (unavailable !== null) throw new Error(unavailable);
    fs.mkdirSync(workspace, { recursive: true, mode: 0o700 });
    controller.phase = "pairing";
    controller.status = "Offline";
    /** @type {PairingSession} */
    const session = {
      controller,
      request,
      origin,
      generation: controller.generation,
      spaceKey: key,
      workspace,
      token: randomSecret(),
      pollSecret: randomSecret(),
      device: null,
      expiresIn: 900,
      interval: 2,
      cancelled: false,
      abort: new AbortController(),
    };
    // Cleanup waits for this promise, so it must exist before the first request:
    // a Stop during the initial POST would otherwise look like a stuck service.
    let settled = false;
    session.done = /** @type {Promise<void>} */ (
      new Promise((resolve) => {
        session.settle = () => {
          if (settled) return;
          settled = true;
          ctx.pairingSessions.delete(session);
          resolve();
        };
      })
    );
    controller.connect = session;
    ctx.pairingSessions.add(session);
    ctx.installDriver(controller);
    ctx.installMenu();
    let started;
    try {
      started = await startRemotePairing(origin, {
        machine: machineName(),
        workspace,
        token: session.token,
        pollSecret: session.pollSecret,
        fetchImpl: fetch,
        signal: session.abort.signal,
      });
    } catch (error) {
      // Snapshot before this catch clears the handle: `sessionIsLive` compares
      // `controller.connect` with the session, so it turns false as soon as the
      // handle is gone and would misread every error as a cancellation.
      const stopped = session.cancelled || !ctx.sessionIsLive(session);
      /** @type {() => void} */ (session.settle)();
      if (controller.connect === session) controller.connect = undefined;
      controller.phase = "offline";
      ctx.installMenu();
      // A User's Stop aborts this request; the page must hear the cancellable
      // terminal state, not a failure. A request that timed out is a failure.
      if (stopped) throw ctx.stalePairing();
      throw error;
    }
    if (!ctx.sessionIsLive(session)) {
      session.cancelled = true;
      session.abort.abort();
      /** @type {() => void} */ (session.settle)();
      if (controller.connect === session) controller.connect = undefined;
      controller.phase = "offline";
      ctx.installMenu();
      throw ctx.stalePairing();
    }
    session.device = started.device;
    session.expiresIn = started.expiresIn;
    session.interval = started.interval;
    session.expiresAt = Date.now() + started.expiresIn * 1000;
    void ctx
      .waitForLocalComputerApproval(session)
      .catch(() => {})
      .finally(() => {
        if (controller.connect === session) controller.connect = undefined;
        if (controller.phase === "pairing") controller.phase = "offline";
        ctx.installMenu();
        /** @type {() => void} */ (session.settle)();
      });
    // The approval is a background fact of the shell, not the answer to the IPC
    // call: the page needs the code at once to send its `computer_add`.
    void (/** @type {Promise<void>} */ (session.done).catch(() => {}));
    return started;
  }

  /** Polls until a signed-in Space page approves the code, or the code expires.
   * @param {PairingSession} session
   */
  async function waitForLocalComputerApproval(session) {
    const { controller } = session;
    let failures = 0;
    const expiresAt = /** @type {number} */ (session.expiresAt);
    while (ctx.sessionIsLive(session) && Date.now() < expiresAt) {
      try {
        const answer = await pollRemotePairing(
          session.origin,
          /** @type {string} */ (session.device),
          session.pollSecret,
          {
            fetchImpl: fetch,
          },
        );
        if (!ctx.sessionIsLive(session)) return ctx.pairingCancelled(controller);
        failures = 0;
        if (answer.state === "gone") break;
        if (answer.state === "approved") {
          try {
            await ctx.finishLocalComputerPairing(session, answer.computer);
            return { ok: true, computer: answer.computer };
          } catch (error) {
            if (/** @type {{ code?: string }} */ (error)?.code === "PAIRING_ABORTED") {
              return ctx.pairingCancelled(controller);
            }
            ctx.emitComputerState(controller, "failed");
            return { ok: false, message: "this computer could not be connected" };
          }
        }
      } catch (error) {
        failures += 1;
        ctx.log("a pairing poll failed; retrying:", errorMessage(error));
      }
      const base =
        failures === 0 ? session.interval * 1000 : Math.min(1000 * 2 ** (failures - 1), 30_000);
      const remaining = expiresAt - Date.now();
      if (remaining <= 0) break;
      try {
        await ctx.wait(Math.min(base, remaining), session.abort.signal);
      } catch {
        return ctx.pairingCancelled(controller);
      }
    }
    if (ctx.sessionIsLive(session)) {
      controller.connect = undefined;
      controller.phase = "offline";
      ctx.installMenu();
      ctx.emitComputerState(controller, "failed");
      ctx.log("the Local Computer pairing did not finish");
      return { ok: false, message: "the pairing code expired before a User approved it" };
    }
    return ctx.pairingCancelled(controller);
  }

  /**
   * Saves the approved pairing, marks the Space, and starts its daemon.
   *
   * A failure before the table and the saved Space are both written takes the
   * record back. The rollback names the key and the Computer this transaction
   * wrote, never a key derived from the Space's current origin: an origin that
   * moved while the write waited would otherwise name a sibling Space's
   * pairing. Once both writes are durable for a live approved request, a
   * daemon that cannot start keeps the approved Computer and credential for
   * the bounded restart instead of leaving an orphan Space Computer.
   * @param {PairingSession} session
   * @param {string} computer
   */
  async function finishLocalComputerPairing(session, computer) {
    const { controller } = session;
    if (!ctx.sessionIsLive(session)) throw ctx.stalePairing();
    const record = { spaceKey: session.spaceKey, computer };
    const wasRejected = controller.credentialRejected;
    let saved = false;
    let marked = false;
    try {
      await applyPairing(ctx.binaryPath(), controller.home, {
        space_key: record.spaceKey,
        space_url: session.origin,
        computer: record.computer,
        token: session.token,
        workspace: session.workspace,
      });
      saved = true;
      if (!ctx.sessionIsLive(session)) throw ctx.stalePairing();
      // A model write that fails leaves the previous list in memory, so there
      // is no flag to restore and the record is still rolled back below.
      ctx.writeModel(selection.setRemoteLocalComputer(ctx.model, controller.key, true));
      marked = true;
      if (!ctx.sessionIsLive(session)) throw ctx.stalePairing();
    } catch (error) {
      controller.credentialRejected = wasRejected;
      if (marked) {
        try {
          ctx.writeModel(selection.setRemoteLocalComputer(ctx.model, controller.key, false));
        } catch (writeError) {
          ctx.log(
            "could not restore the saved Space after a failed pairing:",
            errorMessage(writeError),
          );
        }
      }
      if (saved && record.spaceKey !== null) {
        try {
          await removePairing(ctx.binaryPath(), controller.home, record.spaceKey, {
            computer: record.computer,
          });
        } catch (removeError) {
          ctx.log("could not roll back the Local Computer pairing:", errorMessage(removeError));
        }
      }
      controller.phase = "offline";
      controller.status = "Offline";
      ctx.refreshSpaceLists?.();
      ctx.installMenu();
      throw error;
    }
    // Both writes are durable and the request is still live: this pairing is
    // committed, so starting the daemon may no longer roll it back.
    controller.credentialRejected = false;
    controller.lastFailure = null;
    controller.reportConnectFailure = true;
    controller.phase = "starting";
    controller.status = "Offline";
    ctx.refreshSpaceLists?.();
    ctx.installMenu();
    ctx.emitComputerState(controller, "paired");
    let child;
    try {
      child = await ctx.startControllerDaemon(controller, session.origin);
    } catch (error) {
      if (controller.generation === session.generation) {
        controller.reportConnectFailure = false;
      }
      if (!ctx.sessionIsLive(session)) throw ctx.stalePairing();
      // A spawn that failed before creating a child never reached the close
      // cleanup that returns the controller to Offline.
      if (controller.phase === "starting") {
        controller.phase = "offline";
        controller.status = "Offline";
        ctx.installMenu();
      }
      // Keep the saved pairing and retry this same daemon. A Space that
      // rejected the credential is never repaired or restarted on its own.
      if (!controller.credentialRejected) scheduleControllerRestart(controller);
      throw error;
    }
    if (!ctx.sessionIsLive(session)) {
      if (controller.generation === session.generation) {
        controller.reportConnectFailure = false;
      }
      // A Stop, Remove, or Quit that won the race still ends this exact child.
      // Only the child this transaction started may be touched: a newer
      // generation may already own the controller, so keep the committed
      // pairing and stop no successor daemon or pairing.
      if (controller.daemon === child) {
        controller.daemon = undefined;
        if (controller.generation === session.generation) {
          controller.phase = "offline";
          controller.status = "Offline";
          ctx.refreshSpaceLists?.();
          ctx.installMenu();
        }
      }
      void stopComputerDaemon(child, { force: true, log: ctx.log });
      throw ctx.stalePairing();
    }
    ctx.log(`paired this computer with ${session.origin}`);
    return child;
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

  /**
   * Brings every saved remote Space this computer was explicitly paired with
   * online in the background.
   *
   * The saved list says which Spaces exist; the CLI-owned pairing table says
   * which of them this machine has actually joined. A Space without a pairing
   * record is never paired or started here: adding a computer is always the
   * User's explicit action through the consent dialog or the Space page.
   */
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

  /**
   * Per saved Space, whether this computer is joined to it and whether its
   * daemon is online. The Spaces list reads this to mark "This computer".
   */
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

  /// Shows the same local-start failure in the window and the log tail, whether
  /// the start came from the chooser or from a saved local choice.
  /**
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

  // -------------------------------------------------------------------- choices ---

  return {
    activeComputerState,
    aggregateComputerStatus: shellAggregateComputerStatus,
    aggregateDriverState: shellAggregateDriverState,
    beginLocalComputerPairing,
    cancelOfficeRuntime: cancelOfficeInstalls,
    computerController,
    computerRestartDelay: shellComputerRestartDelay,
    computerSpaceVisibility,
    computerWorkspaceFor,
    connectLocalComputer,
    controllerBusy,
    controllerDaemonLive,
    controllerInUse,
    controllerOnline,
    emitComputerState,
    finishLocalComputerPairing,
    forgetComputerController,
    forgetOwnedPairing,
    installDriver,
    localComputerStatusForPage,
    pairingCancelled,
    pairingFor,
    pairingKeyFor,
    pairingState,
    requestIsLive,
    requestTicket,
    restartControllerDaemon,
    resumeComputerControllers,
    resumeLocalComputer,
    retryLocalComputer,
    retryRemoteComputer,
    runLocalComputer,
    runPairing,
    sessionCookieName,
    sessionIsLive,
    setControllerStatus,
    showLocalStartFailure,
    spaceOriginFor,
    stalePairing,
    startControllerDaemon,
    startLocalComputer,
    startSavedComputerControllers,
    stopAllLocalComputers,
    stopController,
    wait,
    waitForLocalComputerApproval,
    watchForLocalLogin,
    workspaceConflict,
    writeTicketFile,
  };
}

module.exports = Object.assign(createComputer, {
  aggregateComputerStatus,
  aggregateDriverState,
  computerRestartDelay,
  controllerAwaitingUpdate,
  controllerInUse,
  controllerOnline,
  createOfficeEngineScheduler,
  createOfficeRuntimeScheduler,
  daemonStartFailure,
});
