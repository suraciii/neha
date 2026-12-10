// The bundled Local Space and its local Supervisor.
//
// Starting, stopping, and recovering the Space child, the Supervisor that backs
// isolated Hosted Computers, and the paths and environment both need. A caller
// reaches this domain through the shared ctx.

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

    let listening;
    let setup;
    let browser;
    let settled = false;
    const invocation = cliInvocation(binary, ["serve", "--port", "0", "--ui", ui]);
    const child = spawn(invocation.command, invocation.args, {
      env: { ...ctx.spaceEnv(), ...invocation.env },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    ctx.server = child;
    ctx.markLocalServiceStarted();

    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ child, listening, setup, browser });
    };
    const fail = (error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (ctx.server === child) ctx.server = undefined;
      ctx.killTree(child);
      reject(error);
    };
    const timer = setTimeout(() => fail(new Error("the Space did not start in time")), ctx.START_TIMEOUT_MS);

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
    });
    child.once("error", (error) => fail(error));
    child.once("exit", (code, signal) => {
      if (ctx.server === child) ctx.server = undefined;
      fail(new Error(`the Space exited before it was ready (${code ?? signal})`));
    });
  });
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
    return Promise.resolve();
  }
  const task = ctx.closeSpace(child).finally(() => {
    if (ctx.server === child) ctx.server = undefined;
    if (ctx.spaceStopTask === task) ctx.spaceStopTask = null;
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

/** Starts the bundled Local Space once and remembers the page it serves. */
async function ensureLocalSpace(useLocalComputer, useIsolatedComputers = ctx.isolatedComputersWanted()) {
  if (ctx.localRecoveryTask !== null) await ctx.localRecoveryTask;
  if (ctx.localUrl) return ctx.localUrl;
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
  if (useLocalComputer) ctx.watchForLocalLogin(origin);
  ctx.markLocalServiceStarted();
  return ctx.localUrl;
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


  return { closeSpace, computerEnv, discoverOrigin, ensureLocalSpace, isolatedComputersWanted, killTree, localComputerWanted, openLocalSpace, recoverLocalSpaceAfterAbortedInstall, reportSupervisorRegistrationFailed, reportSupervisorUnavailable, spaceEnv, startLocalSupervisor, startSpace, stopSpace, waitForChildClose };
};
