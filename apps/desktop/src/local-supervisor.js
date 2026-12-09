// The Local Space's local Supervisor: `neha supervisor` run as a child process.
//
// A Local Space runs its Hosted Computers inside the Space process. With a
// local Supervisor it runs them in Workers, one container of this machine's
// Docker-compatible engine per Computer. The Supervisor owns that engine and
// answers the same `/v1/workers` contract a containerized Hosted Deployment
// uses. This module owns the Supervisor's process, its startup handshake, and
// the one registration that tells it where the Space listens.
//
// Electron stays out, as in `updater.js`: the shell injects `spawn`, `fetch`,
// the log, and the tree kill, so the handshake is tested without a GUI or an
// engine. The token the Space presents goes into the child's arguments and the
// registration header, never into a log line.

const readline = require("node:readline");
const { cliInvocation } = require("./cli-process");

/** The loopback address the control API binds. Never a wildcard. */
const LOOPBACK = "127.0.0.1";
/** The name a Worker resolves to the Supervisor's bridge. */
const BRIDGE_HOST = "host.docker.internal";
/** The random bytes behind the Bearer token the Space presents. */
const TOKEN_BYTES = 32;
/** How long the Supervisor gets to print both of its listening lines. */
const START_TIMEOUT_MS = 20_000;
/** How long the one registration may take. */
const REGISTER_TIMEOUT_MS = 5_000;
/** How long a graceful stop gets before the process is killed. */
const STOP_TIMEOUT_MS = 5_000;
/** How long a killed process gets to close its streams. */
const KILL_GRACE_MS = 1_000;

/**
 * Reads one line of the Supervisor's startup output.
 *
 * The command prints the control API's loopback address first and the bridge's
 * address second. A port of `0` on the command line makes each line the only
 * place the chosen port is named.
 *
 * @param {string} line
 * @returns {{ listening?: string, bridge?: string } | null}
 */
function parseSupervisorLine(line) {
  const text = String(line).trimEnd();
  const listening = text.match(/^supervisor: listening on (http:\/\/\S+)$/);
  if (listening) return { listening: listening[1] };
  const bridge = text.match(/^supervisor: bridge listening on (http:\/\/\S+)$/);
  if (bridge) return { bridge: bridge[1] };
  return null;
}

/** A Bearer token of 32 random bytes in the URL-safe base64 alphabet. */
function generateToken(randomBytes = require("node:crypto").randomBytes) {
  return randomBytes(TOKEN_BYTES).toString("base64url");
}

/**
 * The command line that starts the Supervisor on this machine only.
 *
 * Both ports are left to the operating system; the two listening lines report
 * them. On Linux the Supervisor binds the bridge to the Docker bridge gateway
 * by itself, which is where a Worker on its network reaches it, so no bridge
 * address is passed there. Everywhere else the bridge is pinned to loopback.
 * The token is never an argument: process listings are readable by other local
 * accounts, and this token can delete and reset Computers. It travels in
 * `NEHA_SUPERVISOR_TOKEN`, which the CLI reads first.
 */
function supervisorArgs({ platform = process.platform, supervisorPort = 0, bridgePort = 0 }) {
  const args = ["supervisor", "--bind", `${LOOPBACK}:${supervisorPort}`];
  if (platform !== "linux") args.push("--bridge-bind", LOOPBACK);
  args.push("--bridge-port", String(bridgePort));
  return args;
}

function portOf(address) {
  const port = Number(new URL(address).port);
  return Number.isInteger(port) && port > 0 ? port : undefined;
}

function waitForClose(child) {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => child.once("close", resolve));
}

/**
 * One local Supervisor for the shell.
 *
 * `start()` resolves once both listeners answered. Until then nothing else
 * holds: `registerSpace()` refuses and `spaceEnv()` is empty. `stop()` ends the
 * process gracefully and may be called at any time.
 */
function createLocalSupervisor(options = {}) {
  const spawn = options.spawn ?? require("node:child_process").spawn;
  const fetch = options.fetch ?? globalThis.fetch;
  const log = options.log ?? (() => {});
  const platform = options.platform ?? process.platform;
  const killTree = options.killTree ?? ((child, signal = "SIGTERM") => { child.kill(signal); });
  const randomBytes = options.randomBytes ?? require("node:crypto").randomBytes;
  const relay = options.relay ?? {};
  const timers = options.timers ?? { setTimeout, clearTimeout };
  const startTimeoutMs = options.startTimeoutMs ?? START_TIMEOUT_MS;
  const registerTimeoutMs = options.registerTimeoutMs ?? REGISTER_TIMEOUT_MS;
  const stopTimeoutMs = options.stopTimeoutMs ?? STOP_TIMEOUT_MS;

  /** The process, from spawn until it exits. */
  let child;
  let token;
  let supervisorPort;
  let bridgePort;
  let stopTask = null;

  function forget() {
    child = undefined;
    token = undefined;
    supervisorPort = undefined;
    bridgePort = undefined;
  }

  /** Whether the shell owes a stop: a process is alive or still being stopped. */
  function isActive() {
    return Boolean(child || stopTask);
  }

  /** Whether the control API answered, so a Space may be pointed at it. */
  function isRunning() {
    return supervisorPort !== undefined && isActive();
  }

  /** Resolves true when the process closes in time, false when the time passes. */
  function closesWithin(closed, milliseconds) {
    return new Promise((resolve) => {
      const timer = timers.setTimeout(() => resolve(false), milliseconds);
      closed.then(() => {
        timers.clearTimeout(timer);
        resolve(true);
      });
    });
  }

  function start(binaryPath, env = process.env) {
    if (isActive()) {
      return Promise.reject(new Error("the local Supervisor is already started"));
    }
    const secret = generateToken(randomBytes);
    const invocation = cliInvocation(binaryPath, supervisorArgs({ platform }));
    const spawned = spawn(invocation.command, invocation.args, {
      // The token is the Supervisor's whole control boundary; keep it out of
      // argv, where every local account can read it, and in the child's
      // environment, which only this account and the child can read.
      env: { ...env, NEHA_SUPERVISOR_TOKEN: secret, ...invocation.env },
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    child = spawned;
    token = secret;
    return new Promise((resolve, reject) => {
      let listening;
      let bridge;
      let settled = false;
      const finish = () => {
        if (settled) return;
        const controlPort = portOf(listening);
        const bridgePort_ = portOf(bridge);
        if (controlPort === undefined || bridgePort_ === undefined) {
          fail(new Error("its listening lines named no port"));
          return;
        }
        settled = true;
        timers.clearTimeout(timer);
        supervisorPort = controlPort;
        bridgePort = bridgePort_;
        log(`the local Supervisor is listening on http://${LOOPBACK}:${supervisorPort}; its bridge port is ${bridgePort}`);
        resolve({ supervisorPort, bridgePort });
      };
      const fail = (error) => {
        if (settled) return;
        settled = true;
        timers.clearTimeout(timer);
        log("the local Supervisor did not start:", error.message);
        void stop().finally(() => reject(error));
      };
      // A process that exits, before or after it was ready, is no longer a
      // service. Forgetting it here keeps a crashed Supervisor from holding
      // the shell's cleanup open.
      const abandon = (error) => {
        if (child === spawned) forget();
        fail(error);
      };
      const timer = timers.setTimeout(
        () => fail(new Error("it did not print its listening lines in time")),
        startTimeoutMs,
      );
      spawned.once("error", (error) => abandon(error));
      spawned.once("exit", (code, signal) =>
        abandon(new Error(`it exited before it was ready (${code ?? signal})`)));
      spawned.stderr.on("data", (chunk) => relay.stderr?.(chunk));
      readline.createInterface({ input: spawned.stdout }).on("line", (line) => {
        relay.stdout?.(line);
        const parsed = parseSupervisorLine(line);
        if (parsed?.listening) listening = parsed.listening;
        if (parsed?.bridge) bridge = parsed.bridge;
        if (listening && bridge) finish();
      });
    });
  }

  /** Tells the Supervisor where the Space listens. The Space must be up first. */
  async function registerSpace(spacePort) {
    if (!isRunning()) throw new Error("the local Supervisor is not running");
    const port = Number(spacePort);
    if (!Number.isInteger(port) || port < 1 || port > 65_535) {
      throw new Error("the Space named no port to register");
    }
    const response = await fetch(`http://${LOOPBACK}:${supervisorPort}/v1/local-space`, {
      method: "PUT",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      body: JSON.stringify({
        url: `http://${BRIDGE_HOST}:${bridgePort}`,
        host: `localhost:${port}`,
      }),
      redirect: "error",
      signal: AbortSignal.timeout(registerTimeoutMs),
    });
    if (response.status !== 204) {
      throw new Error(`the local Supervisor refused the Space registration (${response.status})`);
    }
  }

  /** Stops the Supervisor gracefully. A repeated call shares the stop or does nothing. */
  function stop() {
    if (stopTask !== null) return stopTask;
    const current = child;
    if (!current) return Promise.resolve();
    const task = (async () => {
      const closed = waitForClose(current);
      killTree(current);
      if (await closesWithin(closed, stopTimeoutMs)) return;
      log("the local Supervisor did not stop in time; killing it");
      killTree(current, "SIGKILL");
      await closesWithin(closed, KILL_GRACE_MS);
    })().finally(() => {
      if (child === current) forget();
      if (stopTask === task) stopTask = null;
    });
    stopTask = task;
    return task;
  }

  /** The variables that point a Space at this Supervisor; none while it is not running. */
  function spaceEnv() {
    if (!isRunning()) return {};
    return {
      NEHA_WORKER_SUPERVISOR_URL: `http://${LOOPBACK}:${supervisorPort}`,
      NEHA_WORKER_SUPERVISOR_TOKEN: token,
      NEHA_BOT_SPACE_URL: `http://${BRIDGE_HOST}:${bridgePort}`,
      NEHA_BOT_HOST: "localhost",
    };
  }

  return { start, registerSpace, stop, spaceEnv, isActive, isRunning };
}

module.exports = {
  BRIDGE_HOST,
  LOOPBACK,
  TOKEN_BYTES,
  createLocalSupervisor,
  generateToken,
  parseSupervisorLine,
  supervisorArgs,
};
