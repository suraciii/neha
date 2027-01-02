// Local Computer daemon spawning, control-event stream handling, workspace
// conflict checks, and Space-triggered Desktop update forwarding.

const { messages: desktopMessages } = require("../i18n");
const { controllerAwaitingUpdate, errorMessage } = require("./policies");

/** @typedef {import("./policies").ComputerController} ComputerController */

/**
 * @param {import("../shell-context").ShellDeps & {
 *   controllers: ReturnType<typeof import("./controllers").createComputerControllers>,
 *   noteCredentialRejected: (controller: ComputerController) => void,
 * }} deps
 */
function createComputerDaemon({ ctx, electron, lib, controllers, noteCredentialRejected }) {
  const { dialog } = electron;
  const {
    CREDENTIAL_REJECTED,
    clearTimeout,
    cliInvocation,
    desktopControlStatus,
    fs,
    parseDesktopControlEvent,
    pathsOverlap,
    process,
    readPairings,
    redactLocalComputerLogLine,
    readline,
    selection,
    sendDesktopUpdateProgress,
    setTimeout,
    spaceKey,
    spawn,
    stopComputerDaemon,
  } = lib;
  const {
    cancelIdleRestart,
    clearRemoteAction,
    noteRemoteAction,
    noteRemoteActionStart,
    scheduleControllerRestart,
    scheduleIdleRestart,
  } = controllers;

  /**
   * Pending acknowledgements from each daemon's stdout control pipe, keyed by
   * the child that emitted `desktop_update`. A child replacement starts clean.
   * @type {WeakMap<object, Map<string, Set<(acked: boolean) => void>>>}
   */
  const ackWaiters = new WeakMap();

  /**
   * Waits for the daemon's `desktop_update_ack` for one request, or resolves
   * after the bounded timeout. The returned promise never rejects.
   * @param {ComputerController} controller
   * @param {object} child
   * @param {string} requestId
   * @param {number} [timeoutMs]
   * @returns {Promise<boolean>}
   */
  function waitForDesktopUpdateAck(controller, child, requestId, timeoutMs = 1500) {
    if (!controller || controller.daemon !== child) return Promise.resolve(false);
    if (!child || typeof child !== "object") return Promise.resolve(false);
    if (typeof requestId !== "string" || requestId === "") return Promise.resolve(false);
    const delay = Number.isFinite(timeoutMs) && timeoutMs >= 0 ? timeoutMs : 1500;
    return new Promise((resolve) => {
      let waiters = ackWaiters.get(child);
      if (waiters === undefined) {
        waiters = new Map();
        ackWaiters.set(child, waiters);
      }
      let resolvers = waiters.get(requestId);
      if (resolvers === undefined) {
        resolvers = new Set();
        waiters.set(requestId, resolvers);
      }
      /** @type {ReturnType<typeof setTimeout> | null} */
      let timer = null;
      /** @param {boolean} acked */
      const finish = (acked) => {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
        const current = ackWaiters.get(child);
        const group = current?.get(requestId);
        if (group) {
          group.delete(finish);
          if (group.size === 0) {
            current?.delete(requestId);
            if (current && current.size === 0) ackWaiters.delete(child);
          }
        }
        resolve(acked);
      };
      resolvers.add(finish);
      timer = setTimeout(() => finish(false), delay);
      timer.unref?.();
    });
  }

  /** @param {object} child @param {string} requestId */
  function resolveDesktopUpdateAck(child, requestId) {
    const waiters = ackWaiters.get(child);
    const resolvers = waiters?.get(requestId);
    if (!resolvers) return;
    for (const finish of [...resolvers]) finish(true);
  }

  /** Resolves every pending acknowledgement waiter for a released child.
   * @param {object} child
   */
  function cancelDesktopUpdateAcks(child) {
    const waiters = ackWaiters.get(child);
    if (!waiters) return;
    for (const resolvers of [...waiters.values()]) {
      for (const finish of [...resolvers]) finish(false);
    }
  }

  /**
   * Hands a Space-triggered update to the shell's updater and reports how it
   * ended. The request is logged by id only: its ticket is a download credential.
   * @param {ComputerController} controller
   * @param {any} child
   * @param {{ request_id: string, target_version: string, manifest_path: string, expected_sha256: string | null, space_url: string | null, desktop_feed_ticket: string | null, auto_install: boolean }} request
   */
  function forwardDesktopUpdate(controller, child, request) {
    const updater = ctx.desktopUpdater;
    const reportFailed = (/** @type {string} */ message) => {
      if (request.auto_install !== true || controller.daemon !== child) return;
      sendDesktopUpdateProgress(
        child,
        request.request_id,
        { stage: "failed", progress_pct: null, message },
        ctx.log,
      );
    };
    if (typeof updater?.applySpaceUpdate !== "function") {
      ctx.log("the Space asked for a Desktop update but the updater is unavailable");
      reportFailed("The Desktop updater is unavailable.");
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
    const hiddenAutoInstall = () => {
      if (request.auto_install !== true) return false;
      try {
        if (ctx.mainWindow === null || ctx.mainWindow?.isDestroyed?.() === true) return true;
        return ctx.mainWindow?.isVisible?.() === false;
      } catch {
        return false;
      }
    };
    const hooks = {
      /** @param {{ stage: string, progress_pct: number | null, message: string | null }} update */
      progress: (update) => {
        if (controller.daemon !== child) return;
        sendDesktopUpdateProgress(child, request.request_id, update, ctx.log);
      },
      /** @param {string} requestId @param {number} [timeoutMs] */
      waitForDesktopUpdateAck: (requestId, timeoutMs) =>
        waitForDesktopUpdateAck(controller, child, requestId, timeoutMs),
    };
    ctx.log(`the Space asked the Desktop shell to install update ${request.request_id}`);
    Promise.resolve()
      .then(() => updater.applySpaceUpdate(request, hooks))
      .then((result) => {
        if (!result?.ok) {
          ctx.log(
            "the Space-triggered update did not finish:",
            result?.message ?? result?.error ?? "",
          );
          if (
            result?.status === "checking" ||
            result?.status === "downloading" ||
            result?.status === "installing" ||
            result?.status === "ready"
          ) {
            return;
          }
          // A hidden auto-install reports through the Space pipe instead of
          // stealing focus with a modal dialog on an unattended computer.
          if (hiddenAutoInstall()) return;
          const copy = desktopMessages(ctx.effectiveLocale?.(), ctx.appIdentity?.productName);
          const detail =
            result?.supported === false
              ? copy.updateUnsupportedMessage(result.reason, result.message)
              : copy.updateFailedMessage;
          surfaceFailure(detail);
        }
      })
      .catch((/** @type {unknown} */ error) => {
        const message = errorMessage(error);
        ctx.log("the Space-triggered update failed:", message);
        reportFailed(message);
        if (hiddenAutoInstall()) return;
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
   * @param {ComputerController} controller
   * @param {string} spaceUrl
   */
  async function startControllerDaemon(controller, spaceUrl) {
    const key = spaceKey(spaceUrl);
    if (key === null) throw new Error("the Space address is not usable");
    const saved = ctx.pairingFor(controller);
    const workspace = saved === null ? ctx.computerWorkspaceFor(controller) : saved.workspace;
    if (ctx.workspaceConflict(controller, workspace)) {
      throw new Error("its working directory overlaps another Space's");
    }
    const args = ["computer", "run", "--space", key];
    if (saved === null) {
      const unavailable = ctx.workspaceMountProblem?.(workspace) ?? null;
      if (unavailable !== null) throw new Error(unavailable);
      fs.mkdirSync(workspace, { recursive: true });
      args.push("--working-dir", workspace);
    }
    const powerEnv = ctx.desktopPowerEnv?.() ?? {};
    const invocation = cliInvocation(ctx.binaryPath(), args);
    const child = spawn(invocation.command, invocation.args, {
      env: {
        ...ctx.computerEnv(),
        NEHA_DESKTOP_PID: String(process.pid),
        NEHA_DESKTOP_MANAGED: "1",
        NEHA_DESKTOP_SPACE_URL: spaceUrl,
        NEHA_DESKTOP_STOP_ON_EOF: "1",
        NEHA_DESKTOP_AUTO_INSTALL:
          ctx.desktopUpdater?.getState?.()?.autoInstall === true ? "1" : "0",
        NEHA_DESKTOP_KEEP_AWAKE: powerEnv.NEHA_DESKTOP_KEEP_AWAKE ?? "0",
        NEHA_DESKTOP_PREVENT_AUTO_LOCK: powerEnv.NEHA_DESKTOP_PREVENT_AUTO_LOCK ?? "0",
        NEHA_LOG_FORMAT: "json",
        NEHA_LOG: process.env.NEHA_LOG ?? "info",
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
      void stopComputerDaemon(child, { force: true, log: ctx.log });
    }, connectTimeout);
    child.stdin.on("error", (/** @type {unknown} */ error) =>
      ctx.log("the Local Computer stop pipe failed:", errorMessage(error)),
    );
    readline.createInterface({ input: child.stdout }).on("line", (/** @type {string} */ line) => {
      if (controller.daemon !== child) return;
      const event = parseDesktopControlEvent(line);
      if (event === null) {
        process.stdout.write(`[computer] ${redactLocalComputerLogLine(line)}\n`);
        return;
      }
      if (event.type === "desktop_update_ack") {
        resolveDesktopUpdateAck(child, event.request_id);
        return;
      }
      if (event.type === "desktop_update") {
        forwardDesktopUpdate(controller, child, event.request);
        return;
      }
      if (event.type === "action") {
        if (event.phase === "started") {
          noteRemoteActionStart(controller);
        } else if (event.phase === "finished") {
          noteRemoteAction(controller);
        } else {
          controller.activeActions = Math.max(0, controller.activeActions - 1);
          if (controller.activeActions === 0) {
            clearRemoteAction(controller);
            ctx.installMenu();
            scheduleIdleRestart(controller);
          }
        }
        return;
      }
      if (event.type === "connect_failed" && event.reason === CREDENTIAL_REJECTED) {
        noteCredentialRejected(controller);
        return;
      }
      const status = desktopControlStatus(event);
      if (status !== null) {
        const wasOnline = ctx.controllerOnline(controller);
        ctx.setControllerStatus(controller, status);
        if (controllerAwaitingUpdate(controller) && connectTimer !== null) {
          clearTimeout(connectTimer);
          connectTimer = null;
        }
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
    readline.createInterface({ input: child.stderr }).on("line", (/** @type {string} */ line) => {
      const safeLine = redactLocalComputerLogLine(line);
      process.stderr.write(`[computer:err] ${safeLine}\n`);
      ctx.desktopLog.scope("computer").error(safeLine);
    });
    const released = () => {
      cancelDesktopUpdateAcks(child);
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
      ctx.updateSleepPrevention?.();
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
                if (startedGeneration === controller.generation)
                  scheduleControllerRestart(controller);
              });
          }
          return;
        }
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

  return {
    localComputerStatusForPage,
    runLocalComputer,
    startControllerDaemon,
    workspaceConflict,
  };
}

module.exports = { createComputerDaemon };
