// Pure Local Computer policies and background office-install schedulers.
//
// `createOfficeRuntimeScheduler` is the single writer for `ctx.officeTask` and
// `ctx.officeTasksRunning` inside `src/computer/`.

const { redactText: defaultRedactText } = require("../logs");

/** @typedef {import("../shell-context").ShellContext} ShellContext */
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
 * @param {{ ctx: ShellContext, app: import("electron").App, path: typeof import("node:path"), process: NodeJS.Process, ensure: typeof import("../office-runtime").ensureOfficeRuntime | typeof import("../office-engine").ensureOfficeEngine, manifest: string, directory?: string, resourcesDirectory?: string, failure?: string }} deps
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

module.exports = {
  aggregateComputerStatus,
  aggregateDriverState,
  computerRestartDelay,
  controllerAwaitingUpdate,
  controllerInUse,
  controllerOnline,
  createOfficeEngineScheduler,
  createOfficeRuntimeScheduler,
  daemonStartFailure,
  errorMessage,
  localStartFailure,
};
