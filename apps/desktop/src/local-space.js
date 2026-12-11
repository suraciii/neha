// The bundled Local Space and its local Supervisor.
//
// Starting, stopping, and recovering the Space child, the Supervisor that backs
// isolated Hosted Computers, and the paths and environment both need. A caller
// reaches this domain through the shared ctx.

const selection = require("./selection");

/** How much of the child's stderr a start keeps to recognize a bind refusal. */
const STDERR_LIMIT = 16_384;
/**
 * What each platform prints for a taken TCP port. Other bind failures
 * (permission denied, unavailable address) are not collisions, and the shell
 * must not claim the port is in use for them.
 */
const PORT_CONFLICT_PATTERN =
  /EADDRINUSE|address already in use|only one usage of each socket address|WSAEADDRINUSE|os error 98|\b10048\b/i;

/**
 * The command and environment one Local Space start needs.
 *
 * Remote Access pins the port the proxy fronts and names the canonical HTTPS
 * origin and the proxies the Space may trust. Without it the Space keeps its
 * random loopback port and neither variable reaches it. Never returns a
 * random port while Remote Access is on: a taken port is a failure to report,
 * not a reason to move.
 *
 * @param {{ enabled?: boolean, externalOrigin?: string, port?: number, trustedProxies?: string } | undefined} remoteAccess
 * @param {string} uiDir
 * @returns {{ args: string[], env: Record<string, string> }}
 */
function spaceLaunch(remoteAccess, uiDir) {
  if (remoteAccess?.enabled !== true) {
    return { args: ["serve", "--port", "0", "--ui", uiDir], env: {} };
  }
  const port = remoteAccess.port;
  if (!Number.isInteger(port) || port < 1024 || port > 65535) {
    throw new Error("Remote Access needs a port between 1024 and 65535");
  }
  const origin = selection.normalizeExternalOrigin(remoteAccess.externalOrigin);
  return {
    args: ["serve", "--port", String(port), "--ui", uiDir],
    env: {
      NEHA_PUBLIC_URL: origin,
      NEHA_TRUSTED_PROXIES: String(remoteAccess.trustedProxies ?? ""),
    },
  };
}

/**
 * Whether the Space's stderr (or the error code that ended it) says the
 * configured port is already in use. A test keeps this reusable without
 * spawning anything.
 *
 * @param {unknown} stderr
 * @param {unknown} code
 * @returns {boolean}
 */
function portConflict(stderr, code) {
  if (typeof code === "string" && /EADDRINUSE/i.test(code)) return true;
  return PORT_CONFLICT_PATTERN.test(String(stderr ?? ""));
}

/**
 * The shared shell every domain module reads and writes: configuration, live
 * state, and the functions the modules call by name. The composition root
 * assembles it from this file and the module exports.
 * @typedef {import("./shell-context").ShellContext} ShellContext
 */

/**
 * @param {{ ctx: ShellContext, electron: Record<string, any>, lib: Record<string, any> }} deps
 */
module.exports = function createLocalSpace({ ctx, electron, lib }) {
  const { URL, clearTimeout, cliInvocation, fetch, fs, parseStartupLine, path, process, readline, selection, setTimeout, spawn, spawnSync, startupUrl } = lib;
  /** The one Local Space start in flight, shared by every caller. */
  let startTask = null;
  /** The Remote Access restart barrier; starts and stops run one at a time. */
  let restartTask = null;
  /** How many queued restarts are executing; an inner start must not wait on itself. */
  let restarting = 0;

/** Forgets the address of a Local Space that is no longer answering. */
function forgetLocalSpaceAddress() {
  ctx.localUrl = null;
  ctx.localOrigin = null;
  ctx.localListening = undefined;
  const entry = ctx.spaces.get(selection.LOCAL_KEY);
  if (entry) entry.online = false;
}

/**
 * Points the saved Local Space view at the origin a start just printed.
 *
 * A view's navigation guard is closed over the origin it was created for, so
 * a start on a new port must replace it. Called after every successful start,
 * which also covers the retry path: a failed rebind on the new port leaves the
 * old entry, and Try again must not keep showing the address that stopped
 * answering.
 */
function reconcileLocalSpaceEntry() {
  const entry = ctx.spaces.get(selection.LOCAL_KEY);
  if (!entry) return;
  const url = ctx.localUrl;
  const origin = selection.originKey(url);
  if (entry.url !== url || entry.origin !== origin) {
    if (ctx.liveView(entry.view)) {
      ctx.removeView?.(entry.view);
      entry.view.webContents.close();
    }
    entry.url = url;
    entry.origin = origin;
    entry.view = ctx.createView(url, entry);
    if (entry.view) ctx.watchTitle(entry);
  }
  // The child is new even when the address did not change; a page pointed at
  // the old child must load again before the next show.
  entry.online = false;
}

function computerEnv() {
  const env = { ...process.env, NEHA_COMPUTER_HOME: ctx.computerHome() };
  delete env.NEHA_PUBLIC_URL;
  return env;
}

function spaceEnv() {
  const env = {
    ...process.env,
    NEHA_HOME: ctx.spaceHome(),
    // The bundled Space's `stdio` sandbox denies this directory. The CLI's
    // Computer resolver reads the same variable.
    NEHA_COMPUTER_HOME: ctx.computerHome(),
  };
  // The bundled Space is private. A shell configured for a public proxy must
  // not change its origin or cookie host.
  delete env.NEHA_PUBLIC_URL;
  // Remote Access decides both; a stale value in the shell's environment must
  // not leak into a Space that started without it.
  delete env.NEHA_TRUSTED_PROXIES;
  // The CLI reads NEHA_DOMAIN as another way to ask for an external origin,
  // and NEHA_MULTI_SPACE would make this Local Space multi-Space and disable
  // its dual origin. A shell that exports either cannot turn Remote Access on
  // behind the shell's back.
  delete env.NEHA_DOMAIN;
  delete env.NEHA_MULTI_SPACE;
  // A running local Supervisor backs the Space's Hosted Computers with
  // Workers. The Space reaches it on loopback, and a Worker's Bot CLI reaches
  // the Space through its bridge as `host.docker.internal`.
  if (ctx.localSupervisor.isRunning()) return { ...env, ...ctx.localSupervisor.spaceEnv() };
  // Without a Supervisor the Space would run Hosted Computers out of this
  // computer's directories, which are not where a worker-backed Computer's
  // files are. Its Worker subsystem stays disabled until a later start.
  if (ctx.isolatedSupervisorUnavailable) return { ...env, NEHA_WORKERS_DISABLED: "true" };
  return env;
}

// ---------------------------------------------------------------- selection ---

function startSpace(useLocalComputer) {
  return new Promise((resolve, reject) => {
    const binary = ctx.binaryPath();
    if (!fs.existsSync(binary)) {
      reject(new Error(`the Space binary was not found at ${binary}`));
      return;
    }
    const ui = ctx.uiDir();
    for (const file of ["index.html", "desktop.html", "spaces.html"]) {
      if (!fs.existsSync(path.join(ui, file))) {
        reject(new Error(`the client build is missing ${file} at ${ui}`));
        return;
      }
    }

    const remoteAccess = selection.remoteAccessConfig(ctx.model);
    let launch;
    try {
      launch = spaceLaunch(remoteAccess, ui);
    } catch (error) {
      reject(error);
      return;
    }
    let listening;
    let setup;
    let browser;
    let settled = false;
    let ready = false;
    let stderrText = "";
    /** The exit status, once Node reports it; `close` carries the same pair. */
    let exitStatus = null;
    const invocation = cliInvocation(binary, launch.args);
    const child = spawn(invocation.command, invocation.args, {
      env: { ...ctx.spaceEnv(), ...invocation.env, ...launch.env },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    ctx.server = child;
    ctx.markLocalServiceStarted();

    const finish = () => {
      if (settled) return;
      settled = true;
      ready = true;
      clearTimeout(timer);
      resolve({ child, listening, setup, browser });
    };
    /** Rejects a start whose child is gone, leaving classification to the caller. */
    const rejectStart = (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (ctx.server === child) ctx.server = undefined;
      ctx.killTree(child);
      reject(error);
    };
    /**
     * Rejects only once `close` proves stderr finished draining.
     *
     * Node may emit `exit` before the last stderr bytes are readable, so the
     * complete diagnostic decides the class. Only a real port collision on a
     * pinned Remote Access port gets the actionable settings dialog; a
     * permission or unavailable-address failure stays a normal start failure.
     */
    const failWhenClosed = (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (ctx.server === child) ctx.server = undefined;
      ctx.killTree(child);
      const code = exitStatus?.code ?? error?.code;
      if (remoteAccess.enabled && portConflict(stderrText, code)) {
        error.portConflict = true;
        reportPortConflict(remoteAccess.port);
      }
      reject(error);
    };
    const timer = setTimeout(
      () => rejectStart(new Error("the Space did not start in time")),
      ctx.START_TIMEOUT_MS,
    );

    readline.createInterface({ input: child.stdout }).on("line", (line) => {
      process.stdout.write(`[space] ${line}\n`);
      const parsed = parseStartupLine(line);
      if (!parsed) return;
      if (parsed.listening) {
        listening = parsed.listening;
        setTimeout(finish, ctx.READY_GRACE_MS);
      }
      if (parsed.setup) setup = parsed.setup;
      if (parsed.browser) browser = parsed.browser;
    });
    child.stderr.on("data", (chunk) => {
      process.stderr.write(`[space] ${chunk}`);
      ctx.desktopLog.scope("space").error(String(chunk).trimEnd());
      stderrText = (stderrText + String(chunk)).slice(-STDERR_LIMIT);
    });
    child.once("error", (error) => rejectStart(error));
    child.once("exit", (code, signal) => {
      // Do not fail here: stderr may still be draining into the shell.
      exitStatus = { code, signal };
    });
    child.once("close", (code, signal) => {
      if (!settled) {
        const status = exitStatus ?? { code, signal };
        failWhenClosed(
          new Error(`the Space exited before it was ready (${status.code ?? status.signal})`),
        );
        return;
      }
      const owned = ctx.server === child;
      if (owned) ctx.server = undefined;
      // A child the shell did not stop took its address with it. Clearing the
      // cache makes the next open (or Remote Access retry) start a process
      // instead of returning a URL that no longer answers. A replacement child
      // already owning `ctx.server` keeps its own address.
      if (ready && ctx.spaceStopTask === null && ctx.server === undefined) {
        forgetLocalSpaceAddress();
        ctx.log(`the local Space exited unexpectedly (${code ?? signal})`);
        ctx.installMenu?.();
      }
      ctx.updateSleepPrevention?.();
    });
  });
}

/** Tells the User why a pinned port failed and offers the settings that fix it. */
function reportPortConflict(port) {
  void ctx
    .showMessageDialog({
      type: "error",
      buttons: ["Open Remote Access settings", "Not now"],
      defaultId: 0,
      cancelId: 1,
      message: `Port ${port} is already in use. Remote Access needs this port.`,
      detail:
        "Another program is listening on this port. Stop it, choose a different port in Remote Access settings, or turn Remote Access off. Neha will not switch ports on its own.",
    })
    .then((answer) => {
      if (answer.response === 0) ctx.showRemoteAccessSettings();
    })
    .catch(() => {});
}

async function discoverOrigin(loopback) {
  const response = await fetch(`${loopback}/`, { redirect: "manual" });
  if (!response.ok && !(response.status >= 300 && response.status < 400)) {
    throw new Error(`the Space did not answer at ${loopback} (${response.status})`);
  }
  const location = response.headers.get("location");
  if (location) return new URL(location, loopback).origin;
  return new URL(loopback).origin;
}

function killTree(child, signal = "SIGTERM") {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  if (process.platform === "win32" && child.pid) {
    spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    return;
  }
  child.kill(signal);
}

function waitForChildClose(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => child.once("close", resolve));
}

async function closeSpace(child) {
  const closed = ctx.waitForChildClose(child);
  ctx.killTree(child);
  let timer;
  const stopped = await Promise.race([
    closed.then(() => true),
    new Promise((resolve) => {
      timer = setTimeout(() => resolve(false), ctx.SPACE_STOP_TIMEOUT_MS);
    }),
  ]);
  clearTimeout(timer);
  if (stopped) return;
  ctx.log("the local Space did not stop in time; killing it");
  ctx.killTree(child, "SIGKILL");
  await Promise.race([closed, new Promise((resolve) => setTimeout(resolve, 1_000))]);
}

function stopSpace() {
  if (ctx.spaceStopTask !== null) return ctx.spaceStopTask;
  const child = ctx.server;
  if (!child || child.exitCode !== null || child.signalCode !== null) {
    ctx.server = undefined;
    ctx.updateSleepPrevention?.();
    return Promise.resolve();
  }
  const task = ctx.closeSpace(child).finally(() => {
    if (ctx.server === child) ctx.server = undefined;
    if (ctx.spaceStopTask === task) ctx.spaceStopTask = null;
    ctx.updateSleepPrevention?.();
  });
  ctx.spaceStopTask = task;
  return task;
}

/**
 * Starts the local Supervisor the saved choice asks for, before the Space.
 *
 * A machine without a supported container engine keeps its Local Space: the
 * Space starts as it does without isolated Hosted Computers, and a native
 * dialog says why and offers to turn the choice off. Nothing degrades
 * silently, and a Supervisor that is still stopping goes before a new one.
 */
async function startLocalSupervisor() {
  ctx.markLocalServiceStarted();
  await ctx.localSupervisor.stop();
  try {
    await ctx.localSupervisor.start(ctx.binaryPath());
  } catch {
    await ctx.localSupervisor.stop();
    ctx.isolatedSupervisorUnavailable = true;
    ctx.reportSupervisorUnavailable();
  }
}

function reportSupervisorUnavailable() {
  void ctx.showMessageDialog({
    type: "info",
    buttons: ["Turn off", "Not now"],
    defaultId: 1,
    cancelId: 1,
    message: "Isolated Hosted Computers are not available",
    detail:
      "Neha could not reach a supported container engine on this computer. The Local Space keeps running, and its Hosted Computers stay offline and keep their Docker Workspaces, so their files are never mistaken for this computer's files. " +
      "This computer's Local Computer still works. Isolated Hosted Computers need Docker, OrbStack, or Colima; turn the choice off to run Hosted Computers from this computer's directories instead.",
  })
    .then((answer) => {
      if (answer.response === 0) ctx.writeModel(selection.withIsolatedComputers(ctx.model, false));
    })
    .catch(() => {});
}

/**
 * Says the Local Space's Worker-backed Computers are offline.
 *
 * Registration failing after the Space started is not a reason to restart the
 * Space without its Supervisor: every Hosted Computer of this Local Space is
 * worker-backed while the Supervisor runs, and their files live in Docker
 * volumes. A restart without the environment would silently switch them back
 * to the host Workspace, where their files are not. Keeping the worker-backed
 * Space makes the outage explicit and leaves the Local Computer alone.
 */
function reportSupervisorRegistrationFailed() {
  void ctx.showMessageDialog({
    type: "warning",
    buttons: ["OK"],
    defaultId: 0,
    message: "Isolated Hosted Computers are offline",
    detail:
      "The Local Space started with its local Supervisor, but the Supervisor could not register the Space's new address. " +
      "Hosted Computers stay offline and keep their Docker Workspaces, so they are never mistaken for this computer's files. " +
      "Quit Neha and open the Local Space again to retry. The Local Computer still works.",
  }).catch(() => {});
}

/**
 * Shares the one Local Space start in flight.
 *
 * Two callers that both find no address (a menu open and a Remote Access
 * restart, say) must not each spawn a child: the second waits on the first's
 * promise, and only that promise writes `ctx.server` and the cached origin.
 */
async function ensureLocalSpace(useLocalComputer, useIsolatedComputers = ctx.isolatedComputersWanted()) {
  if (ctx.localRecoveryTask !== null) await ctx.localRecoveryTask;
  if (ctx.localUrl) return ctx.localUrl;
  if (startTask !== null) return startTask;
  // A restart is about to replace whatever a new start would produce. Wait
  // for it unless this call is the restart's own start.
  if (restartTask !== null && restarting === 0) {
    await restartTask;
    if (ctx.localUrl) return ctx.localUrl;
    if (startTask !== null) return startTask;
  }
  const start = startLocalSpaceOnce(useLocalComputer, useIsolatedComputers);
  const guarded = start.finally(() => {
    if (startTask === guarded) startTask = null;
  });
  startTask = guarded;
  return guarded;
}

/** Starts the bundled Local Space once and remembers the page it serves. */
async function startLocalSpaceOnce(useLocalComputer, useIsolatedComputers) {
  ctx.log("starting the local Space");
  // The Supervisor comes first, so the Space finds it listening when it
  // starts. One that could not start leaves the Space as it is without one.
  ctx.isolatedSupervisorUnavailable = false;
  if (useIsolatedComputers) await ctx.startLocalSupervisor();
  let started = await ctx.startSpace(useLocalComputer);
  if (ctx.localSupervisor.isRunning()) {
    try {
      await ctx.localSupervisor.registerSpace(new URL(started.listening).port);
    } catch (error) {
      // The Space started believing a Supervisor backs its Hosted Computers.
      // Restarting it without one would switch every Hosted Computer from its
      // Docker Workspace to the host directory while the same records still
      // name the volume; keep the worker-backed Space and report the outage.
      ctx.log("the local Supervisor could not register the Space:", error.message);
      ctx.reportSupervisorRegistrationFailed();
    }
  }
  ctx.log(`the Space is ready at ${started.listening}`);
  const origin = await ctx.discoverOrigin(started.listening);
  ctx.log(`the browser origin is ${origin}`);
  ctx.localOrigin = origin;
  ctx.localListening = started.listening;
  ctx.localUrl = startupUrl(started, origin);
  // A start on a new port must replace a view whose guard still names the old
  // one; this also reconciles the entry after a failed rebind is retried.
  reconcileLocalSpaceEntry();
  if (useLocalComputer) ctx.watchForLocalLogin(origin);
  ctx.markLocalServiceStarted();
  ctx.updateSleepPrevention?.();
  return ctx.localUrl;
}

/**
 * Applies changed Remote Access settings to a running Local Space, one at a
 * time.
 *
 * The port and the injected environment are fixed when the child starts, so a
 * saved change means one stop and one start, in that order. Nothing is
 * restarted when the Space is stopped: the next ordinary start reads the
 * saved settings. The Local Space page reloads at the address the new start
 * prints, and the Local Computer consent resumes through `ensureLocalSpace`.
 */
function restartLocalSpace() {
  // A save and the menu's Turn off may overlap; each queued restart runs
  // after the previous one finishes, so only one child is ever started at a
  // time and the last one is the child the shell owns.
  const task = (restartTask ?? Promise.resolve()).then(runRestartLocalSpace, runRestartLocalSpace);
  restartTask = task.then(() => undefined, () => undefined);
  return task;
}

async function runRestartLocalSpace() {
  // Never stop a child another caller is still starting: wait for that
  // caller's start to finish (or fail) first, then take ownership.
  if (startTask !== null) await startTask.catch(() => {});
  if (!ctx.server) {
    ctx.updateSleepPrevention?.();
    return false;
  }
  restarting += 1;
  try {
    ctx.log("restarting the local Space to apply Remote Access settings");
    // The Local Computer daemon talks to the Space this restart ends. Its
    // watcher would otherwise hold a cookie for an origin that no longer runs.
    const controller = ctx.computerControllers.get(selection.LOCAL_KEY);
    if (controller) await ctx.stopController(controller);
    await ctx.stopSpace();
    forgetLocalSpaceAddress();
    try {
      // The start reconciles the saved entry and its view with the origin it
      // printed, so a retry on a new port never keeps the address it lost.
      await ctx.ensureLocalSpace(ctx.localComputerWanted());
    } catch (error) {
      forgetLocalSpaceAddress();
      if (ctx.activeKey === selection.LOCAL_KEY) {
        ctx.activeKey = null;
        await ctx.showLauncher();
      }
      throw error;
    }
    if (ctx.activeKey === selection.LOCAL_KEY && ctx.spaces.has(selection.LOCAL_KEY)) {
      // The replacement view loads its first page at the reconciled origin.
      await ctx.showSpace(selection.LOCAL_KEY);
    }
    ctx.installMenu();
    ctx.applyWindowTitle?.();
    ctx.updateSleepPrevention?.();
    return true;
  } finally {
    restarting -= 1;
  }
}

/** A stopped Local Space must be started again after an aborted install. */
function recoverLocalSpaceAfterAbortedInstall() {
  const pendingCleanup = ctx.cleanupTask;
  ctx.invalidateCleanup();
  void ctx.stopController(ctx.computerController(selection.LOCAL_KEY));
  ctx.localUrl = null;
  ctx.localOrigin = null;
  ctx.localListening = null;
  const entry = ctx.spaces.get(selection.LOCAL_KEY);
  if (entry) {
    ctx.spaces.delete(selection.LOCAL_KEY);
    entry.view.webContents.close();
  }
  if (ctx.activeKey === selection.LOCAL_KEY) {
    ctx.activeKey = null;
    if (ctx.mainWindow) ctx.showLauncher();
    else ctx.installMenu();
  }
  if (ctx.localRecoveryTask === null && pendingCleanup !== null) {
    const recovery = pendingCleanup.then(() => {}, () => {}).finally(() => {
      if (ctx.localRecoveryTask === recovery) ctx.localRecoveryTask = null;
      ctx.resumeComputerControllers();
    });
    ctx.localRecoveryTask = recovery;
  } else {
    ctx.resumeComputerControllers();
  }
}

/**
 * Starts the Local Computer again for a Local Space that already runs.
 *
 * The consent was recorded when the User chose it, so returning to this Space
 * only resumes what that choice asked for; it never asks again and never
 * forgets the answer.
 */
function localComputerWanted() {
  return ctx.model.local?.localComputer === true;
}

function isolatedComputersWanted() {
  return ctx.model.local?.isolatedComputers === true;
}

/** Reads one Space's waiting count off the title it writes. */
async function openLocalSpace(useLocalComputer, useIsolatedComputers = false) {
  // Returning to a Local Space that already runs keeps its daemon and the
  // consent the User gave for it; only a fresh start picks the choice again.
  const fresh = ctx.localUrl === null;
  if (fresh) {
    void ctx.stopController(ctx.computerController(selection.LOCAL_KEY));
    ctx.writeModel(selection.withLocal(ctx.model, {
      localComputer: useLocalComputer,
      isolatedComputers: useIsolatedComputers,
    }));
  }
  await ctx.showSpace(selection.LOCAL_KEY);
  if (!fresh) ctx.resumeLocalComputer();
  ctx.log(`opened the local Space at ${ctx.localOrigin}`);
}


  return { closeSpace, computerEnv, discoverOrigin, ensureLocalSpace, isolatedComputersWanted, killTree, localComputerWanted, openLocalSpace, recoverLocalSpaceAfterAbortedInstall, reportSupervisorRegistrationFailed, reportSupervisorUnavailable, restartLocalSpace, spaceEnv, startLocalSupervisor, startSpace, stopSpace, waitForChildClose };
};

// The launch rules stay callable without an Electron shell: the tests exercise
// the exact arguments and environment a pinned Remote Access start uses.
module.exports = Object.assign(module.exports, { spaceLaunch, portConflict });
