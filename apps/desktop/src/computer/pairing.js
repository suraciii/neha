// Local and Hosted Space pairing flows, ticket exchange, login watching,
// consent prompts, approval polling, and rollback.

const { CHANNELS } = require("../ipc-channels");
const { messages: desktopMessages } = require("../i18n");
const { spaceEndpoints } = require("../generated/endpoints");
const { daemonStartFailure, errorMessage, localStartFailure } = require("./policies");

/** @typedef {import("./policies").ComputerController} ComputerController */
/** @typedef {import("./policies").Cookie} Cookie */
/** @typedef {import("./policies").PairingRequest} PairingRequest */
/** @typedef {import("./policies").PairingSession} PairingSession */

/**
 * @param {import("../shell-context").ShellDeps & {
 *   controllers: ReturnType<typeof import("./controllers").createComputerControllers>,
 *   scheduleOfficeInstalls: () => void,
 * }} deps
 */
function createComputerPairing({ ctx, electron, lib, controllers, scheduleOfficeInstalls }) {
  const { session } = electron;
  const {
    AbortController,
    URL,
    applyPairing,
    clearTimeout,
    cliInvocation,
    fetch,
    fs,
    logs,
    machineName,
    path,
    pollRemotePairing,
    process,
    randomSecret,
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
  const { cancelControllerRestart, cancelIdleRestart, scheduleControllerRestart } = controllers;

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
              // daemon's own connected control event on its stdout pipe, which
              // is the same signal `localComputerStatusForPage` reads. Ending
              // the watcher here is enough.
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
      ctx.emitComputerState(controller, "connected");
      return { ok: true };
    }
    const rePair = controller.credentialRejected;
    controller.retrying = true;
    if (controller.watcher) {
      const watcher = controller.watcher;
      controller.watcher = undefined;
      watcher.abort();
    }
    /** @type {AbortController | null} */
    let attempt = null;
    try {
      if (ctx.controllerDaemonLive(controller)) {
        await ctx.stopController(controller, { force: true });
      }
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
      if (controllerAttempt.signal.aborted) return { ok: false, cancelled: true };
      if (controller.generation !== generation) {
        if (ctx.controllerDaemonLive(controller)) {
          await ctx.stopController(controller, { force: true });
        }
        return { ok: false, cancelled: true };
      }
      if (!result.ok) {
        if (result.paired) controller.credentialRejected = false;
        ctx.emitComputerState(controller, "failed", result.message);
        return result;
      }
      controller.credentialRejected = false;
      return { ok: true };
    } finally {
      controller.retrying = false;
      if (attempt !== null && controller.watcher === attempt) controller.watcher = undefined;
      ctx.installMenu();
    }
  }

  /**
   * Restarts a paired Hosted Space's Local Computer daemon without creating a
   * duplicate Computer record.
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
    const workspace = ctx.computerWorkspaceFor(controller);
    if (!ctx.requestIsLive(request)) throw ctx.stalePairing();
    if (ctx.workspaceConflict(controller, workspace)) {
      throw new Error("this Space's working directory would overlap another Space's");
    }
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
      const stopped = session.cancelled || !ctx.sessionIsLive(session);
      /** @type {() => void} */ (session.settle)();
      if (controller.connect === session) controller.connect = undefined;
      controller.phase = "offline";
      ctx.installMenu();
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
      if (controller.phase === "starting") {
        controller.phase = "offline";
        controller.status = "Offline";
        ctx.installMenu();
      }
      if (!controller.credentialRejected) scheduleControllerRestart(controller);
      throw error;
    }
    if (!ctx.sessionIsLive(session)) {
      if (controller.generation === session.generation) {
        controller.reportConnectFailure = false;
      }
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

  return {
    beginLocalComputerPairing,
    connectLocalComputer,
    emitComputerState,
    finishLocalComputerPairing,
    noteCredentialRejected,
    pairingCancelled,
    pairingState,
    requestIsLive,
    requestTicket,
    retryLocalComputer,
    retryRemoteComputer,
    runPairing,
    sessionCookieName,
    sessionIsLive,
    stalePairing,
    startLocalComputer,
    wait,
    waitForLocalComputerApproval,
    watchForLocalLogin,
    writeTicketFile,
  };
}

module.exports = { createComputerPairing };
