// The bundled Local Space.
//
// Starting, stopping, and recovering the Space child, plus the paths and
// environment it needs. A caller reaches this domain through the shared ctx.

const selection = require("./selection");
const { messages: desktopMessages } = require("./i18n");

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
 * The mode one saved Remote Access record launches with.
 *
 * Records from shells or files before relay mode existed kept Remote Access
 * on through the proxy, so an enabled record without a mode is a proxy start.
 *
 * @param {{ enabled?: boolean, mode?: string } | undefined} remoteAccess
 * @returns {"relay" | "proxy"}
 */
function remoteAccessMode(remoteAccess) {
  if (remoteAccess?.mode === "relay" || remoteAccess?.mode === "proxy") {
    return remoteAccess.mode;
  }
  return remoteAccess?.enabled === true ? "proxy" : "relay";
}

/**
 * The command and environment one Local Space start needs.
 *
 * Proxy Remote Access pins the port the proxy fronts and names the canonical
 * HTTPS origin and the proxies the Space may trust. Relay Remote Access keeps
 * the random loopback port, names the relay origin, and passes only the file
 * holding the invite token; its environment stays empty. Without Remote
 * Access the Space keeps its random loopback port and receives no relay flags
 * or variables. Never returns a random port while proxy Remote Access is on:
 * a taken port is a failure to report, not a reason to move.
 *
 * @param {{ enabled?: boolean, mode?: string, relayUrl?: string, externalOrigin?: string, port?: number, trustedProxies?: string } | undefined} remoteAccess
 * @param {string} uiDir
 * @param {string} [relayTokenFile]
 * @returns {{ args: string[], env: Record<string, string> }}
 */
function spaceLaunch(remoteAccess, uiDir, relayTokenFile) {
  if (remoteAccess?.enabled !== true) {
    return { args: ["serve", "--port", "0", "--ui", uiDir], env: {} };
  }
  if (remoteAccessMode(remoteAccess) === "relay") {
    const relayUrl = selection.normalizeRelayUrl(remoteAccess.relayUrl);
    if (typeof relayTokenFile !== "string" || relayTokenFile.trim() === "") {
      throw new Error("Relay Remote Access needs a relay token file");
    }
    return {
      args: [
        "serve",
        "--port",
        "0",
        "--ui",
        uiDir,
        "--relay",
        relayUrl,
        "--relay-token-file",
        relayTokenFile,
      ],
      env: {},
    };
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
  /** The restart a caller is waiting for, cleared when it settles. */
  let pendingRestart = null;

/** Whether a start or restart is still in flight. */
function localSpaceTransitionsPending() {
  return startTask !== null || pendingRestart !== null;
}

/**
 * Waits for every in-flight Local Space start and restart to settle.
 *
 * Cleanup uses this before it stops anything: a restart that is between its
 * stop and start could otherwise spawn a child after cleanup already looked.
 * The loop covers a transition queued by one that was running when the wait
 * began.
 */
async function waitForLocalSpaceTransitions() {
  for (;;) {
    const pending = [startTask, pendingRestart].filter((task) => task !== null);
    if (pending.length === 0) return;
    await Promise.all(pending.map((task) => task.catch(() => {})));
  }
}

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
  const env = {
    ...process.env,
    // Name both Neha data roots so the daemon can refuse them as working
    // folders or workspaces; the desktop process usually has no NEHA_HOME.
    NEHA_HOME: ctx.spaceHome(),
    NEHA_COMPUTER_HOME: ctx.computerHome(),
  };
  delete env.NEHA_PUBLIC_URL;
  // The Local Computer daemon runs the User's commands; inherited relay
  // settings must not leak into them either.
  delete env.NEHA_RELAY_URL;
  delete env.NEHA_RELAY_TOKEN;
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
  // Relay settings travel only through the launch arguments and token file;
  // a stale relay variable in the shell's environment never reaches a child.
  delete env.NEHA_RELAY_URL;
  delete env.NEHA_RELAY_TOKEN;
  return env;
}

// ---------------------------------------------------------------- selection ---

function startSpace() {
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
    const mode = remoteAccessMode(remoteAccess);
    const isRelay = remoteAccess.enabled && mode === "relay";
    const relayTokenFile =
      typeof ctx.relayTokenFile === "function"
        ? ctx.relayTokenFile()
        : path.join(
            typeof ctx.spaceHome === "function"
              ? ctx.spaceHome()
              : path.join(ctx.userDataDir(), "space"),
            "host",
            "relay-token",
          );
    let launch;
    try {
      launch = spaceLaunch(remoteAccess, ui, relayTokenFile);
      if (isRelay) {
        // A cold start launches a saved relay Space before any Remote Access
        // view or save runs. Prepare the token first so a legacy file is
        // migrated into the fence before the CLI reads the new path, and
        // never start the child with a token path that does not exist.
        const prepared =
          typeof ctx.prepareRelayToken === "function"
            ? ctx.prepareRelayToken()
            : typeof ctx.hasRelayToken === "function"
              ? { ok: ctx.hasRelayToken() === true }
              : { ok: false };
        if (prepared?.ok !== true) {
          throw new Error(
            prepared?.message || "Relay Remote Access needs a saved relay invite token.",
          );
        }
      }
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
    let relayReset = false;
    /** The exit status, once Node reports it; `close` carries the same pair. */
    let exitStatus = null;
    /** Clears the child's relay state once, without touching a replacement. */
    const resetRelay = () => {
      if (!isRelay || relayReset) return;
      relayReset = true;
      ctx.relayReporter?.reset();
    };
    const invocation = cliInvocation(binary, launch.args);
    const child = spawn(invocation.command, invocation.args, {
      env: { ...ctx.spaceEnv(), ...invocation.env, ...launch.env },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    ctx.server = child;
    ctx.markLocalServiceStarted();
    if (isRelay) ctx.relayReporter?.connecting();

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
      resetRelay();
      ctx.killTree(child);
      ctx.updateSleepPrevention?.();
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
      resetRelay();
      ctx.killTree(child);
      const code = exitStatus?.code ?? error?.code;
      if (remoteAccess.enabled && mode === "proxy" && portConflict(stderrText, code)) {
        error.portConflict = true;
        reportPortConflict(remoteAccess.port);
      }
      ctx.updateSleepPrevention?.();
      reject(error);
    };
    const timer = setTimeout(
      () => rejectStart(new Error("the Space did not start in time")),
      ctx.START_TIMEOUT_MS,
    );

    readline.createInterface({ input: child.stdout }).on("line", (line) => {
      process.stdout.write(`[space] ${line}\n`);
      // A replaced child can still drain stdout after exit; only the child the
      // shell currently owns may move the startup or relay state.
      if (ctx.server !== child) return;
      const parsed = parseStartupLine(line);
      if (!parsed) return;
      // Only a relay child's own status line moves the relay state; another
      // mode's output that happens to mention the phrase is ignored.
      if (isRelay && parsed.relay) {
        if (parsed.relay === "connected") {
          ctx.relayReporter?.connected(parsed.relayOrigin);
        } else if (parsed.relay === "disconnected") {
          ctx.relayReporter?.disconnected();
        } else if (parsed.relay === "auth_failed") {
          ctx.relayReporter?.authFailed();
        }
        return;
      }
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
      if (ctx.server === undefined) resetRelay();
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
  const copy = desktopMessages(ctx.effectiveLocale());
  void ctx
    .showMessageDialog({
      type: "error",
      buttons: [copy.portConflictDismiss, copy.portConflictOpenSettings],
      defaultId: 1,
      cancelId: 0,
      noLink: true,
      message: copy.portConflictMessage(port),
      detail: copy.portConflictDetail,
    })
    .then((answer) => {
      if (answer.response === 1) ctx.showRemoteAccessSettings();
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
    ctx.relayReporter?.reset();
    // A user stop (or quit) is not a failed restart waiting to retry.
    ctx.localSpaceNeedsStart = false;
    ctx.updateSleepPrevention?.();
    return Promise.resolve();
  }
  const task = ctx.closeSpace(child).finally(() => {
    if (ctx.server === child) ctx.server = undefined;
    // A reset before `ctx.server` is gone would report a running Space with no
    // relay state, which the launcher renders as a pending pause.
    if (ctx.server === undefined) ctx.relayReporter?.reset();
    if (ctx.spaceStopTask === task) ctx.spaceStopTask = null;
    ctx.localSpaceNeedsStart = false;
    ctx.updateSleepPrevention?.();
  });
  ctx.spaceStopTask = task;
  return task;
}

/**
 * Shares the one Local Space start in flight.
 *
 * Two callers that both find no address (a menu open and a Remote Access
 * restart, say) must not each spawn a child: the second waits on the first's
 * promise, and only that promise writes `ctx.server` and the cached origin.
 */
async function ensureLocalSpace({ fromRestart = false } = {}) {
  if (ctx.quitting) throw new Error("Neha is quitting");
  if (ctx.localRecoveryTask !== null) await ctx.localRecoveryTask;
  // A restart replaces the address; an open that arrives while it is between
  // stop and start must wait for the new origin instead of resuming the old one.
  if (restartTask !== null && !fromRestart) {
    await restartTask;
    if (ctx.localUrl) {
      ctx.resumeLocalComputer();
      return ctx.localUrl;
    }
    if (startTask !== null) return startTask;
  }
  if (ctx.localUrl) {
    // A Local Space that is already running still owns this computer: a
    // daemon that dropped while another Space was shown must come back.
    ctx.resumeLocalComputer();
    return ctx.localUrl;
  }
  if (startTask !== null) return startTask;
  const start = startLocalSpaceOnce();
  const guarded = start.finally(() => {
    if (startTask === guarded) startTask = null;
  });
  startTask = guarded;
  return guarded;
}

/** Stops the child a half-finished start left up, then reports the quit. */
async function abortStart(started) {
  if (started?.child) {
    if (ctx.server === started.child) ctx.server = undefined;
    await closeSpace(started.child);
  }
  throw new Error("Neha is quitting");
}

/** Starts the bundled Local Space once and remembers the page it serves. */
async function startLocalSpaceOnce() {
  if (ctx.quitting) throw new Error("Neha is quitting");
  ctx.log("starting the local Space");
  const started = await ctx.startSpace();
  if (ctx.quitting) await abortStart(started);
  ctx.log(`the Space is ready at ${started.listening}`);
  const origin = await ctx.discoverOrigin(started.listening);
  if (ctx.quitting) await abortStart(started);
  ctx.log(`the browser origin is ${origin}`);
  ctx.localOrigin = origin;
  ctx.localListening = started.listening;
  ctx.localUrl = startupUrl(started, origin);
  // A start on a new port must replace a view whose guard still names the old
  // one; this also reconciles the entry after a failed rebind is retried.
  reconcileLocalSpaceEntry();
  ctx.resumeLocalComputer();
  ctx.markLocalServiceStarted();
  ctx.localSpaceNeedsStart = false;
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
  pendingRestart = task;
  void task
    .finally(() => {
      if (pendingRestart === task) pendingRestart = null;
    })
    .catch(() => {});
  return task;
}

async function runRestartLocalSpace() {
  // Never stop a child another caller is still starting: wait for that
  // caller's start to finish (or fail) first, then take ownership.
  if (startTask !== null) await startTask.catch(() => {});
  // Quitting or updating wins over a settings change: cleanup stops what is
  // running instead of this restart replacing it.
  if (ctx.quitting) return false;
  if (!ctx.server) {
    ctx.updateSleepPrevention?.();
    return false;
  }
  ctx.log("restarting the local Space to apply Remote Access settings");
  // The Local Computer daemon talks to the Space this restart ends. Its
  // watcher would otherwise hold a cookie for an origin that no longer runs.
  const controller = ctx.computerControllers.get(selection.LOCAL_KEY);
  if (controller) await ctx.stopController(controller);
  if (ctx.quitting) return false;
  await ctx.stopSpace();
  if (ctx.quitting) return false;
  forgetLocalSpaceAddress();
  try {
    // The start reconciles the saved entry and its view with the origin it
    // printed, so a retry on a new port never keeps the address it lost.
    await ctx.ensureLocalSpace({ fromRestart: true });
  } catch (error) {
    // During quit/update cleanup already has (or is about to have) the
    // child; remembering a retry would only resurrect it later.
    if (ctx.quitting) throw error;
    // The Space is stopped because a restart failed; the next save of any
    // Remote Access state (a new port, or Off) must start it again.
    ctx.localSpaceNeedsStart = true;
    forgetLocalSpaceAddress();
    if (ctx.activeKey === selection.LOCAL_KEY) {
      ctx.activeKey = null;
      await ctx.showLauncher();
    }
    throw error;
  }
  if (ctx.quitting) return false;
  if (ctx.activeKey === selection.LOCAL_KEY && ctx.spaces.has(selection.LOCAL_KEY)) {
    // The replacement view loads its first page at the reconciled origin.
    await ctx.showSpace(selection.LOCAL_KEY, null, false, { fromRestart: true });
  }
  ctx.installMenu();
  ctx.applyWindowTitle?.();
  ctx.updateSleepPrevention?.();
  return true;
}

/** A stopped Local Space must be started again after an aborted install. */
function recoverLocalSpaceAfterAbortedInstall() {
  const pendingCleanup = ctx.cleanupTask;
  ctx.invalidateCleanup();
  void ctx.stopController(ctx.computerController(selection.LOCAL_KEY));
  ctx.localUrl = null;
  ctx.localOrigin = null;
  ctx.localListening = null;
  // An aborted update leaves the Local Space stopped on purpose; a Remote
  // Access save must not treat that as a failed restart waiting to retry.
  ctx.localSpaceNeedsStart = false;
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
 * Opens the Local Space.
 *
 * This machine is the Local Space's execution environment, not an optional
 * device: opening the Space always starts its Local Computer. The old saved
 * preference is written true once so older shells read a consistent model, but
 * nothing gates the daemon on it any more.
 */
async function openLocalSpace() {
  const fresh = ctx.localUrl === null;
  if (fresh) {
    // The start below resumes this computer only after the old daemon is
    // gone; resuming while its close is still in flight would no-op.
    await ctx.stopController(ctx.computerController(selection.LOCAL_KEY));
    ctx.writeModel(selection.withLocal(ctx.model, { localComputer: true }));
  }
  await ctx.showSpace(selection.LOCAL_KEY);
  ctx.log(`opened the local Space at ${ctx.localOrigin}`);
}


  return { closeSpace, computerEnv, discoverOrigin, ensureLocalSpace, killTree, localSpaceTransitionsPending, openLocalSpace, recoverLocalSpaceAfterAbortedInstall, restartLocalSpace, spaceEnv, startSpace, stopSpace, waitForChildClose, waitForLocalSpaceTransitions };
};

// The launch rules stay callable without an Electron shell: the tests exercise
// the exact arguments and environment a pinned Remote Access start uses.
module.exports = Object.assign(module.exports, { spaceLaunch, portConflict });
