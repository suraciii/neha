const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { PassThrough } = require("node:stream");
const { test } = require("node:test");
const {
  BRIDGE_HOST,
  TOKEN_BYTES,
  createLocalSupervisor,
  generateToken,
  parseSupervisorLine,
  supervisorArgs,
} = require("../src/local-supervisor");

const BIN = "/opt/neha/bin/neha";
/** What `generateToken` makes of 32 bytes that all read as `a`. */
const TOKEN = Buffer.alloc(TOKEN_BYTES, "a").toString("base64url");

/** A spawned Supervisor with streams but no real process behind it. */
function fakeChild({ ignoresTerm = false } = {}) {
  const child = new EventEmitter();
  child.pid = 4242;
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.signals = [];
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  // A graceful stop closes on the next tick; a stubborn one only closes for a kill.
  child.kill = (signal = "SIGTERM") => {
    child.killed = true;
    child.signals.push(signal);
    if (signal !== "SIGKILL" && ignoresTerm) return;
    setImmediate(() => {
      child.exitCode = null;
      child.signalCode = signal;
      child.emit("exit", null, signal);
      child.emit("close", null, signal);
    });
  };
  return child;
}

function harness(t, options = {}) {
  const calls = [];
  const logs = [];
  const output = [];
  let child = fakeChild(options);
  const supervisor = createLocalSupervisor({
    platform: options.platform ?? "linux",
    randomBytes: (bytes) => {
      calls.push(["randomBytes", bytes]);
      return Buffer.alloc(bytes, "a");
    },
    spawn: (binary, args, spawnOptions) => {
      calls.push(["spawn", binary, args, spawnOptions]);
      if (options.spawnError) {
        setImmediate(() => child.emit("error", new Error("spawn ENOENT")));
      }
      return child;
    },
    fetch: async (url, init) => {
      calls.push(["fetch", url, init]);
      return options.fetch ? options.fetch(url, init) : new Response(null, { status: 204 });
    },
    killTree: (target, signal) => {
      calls.push(["killTree", signal ?? "SIGTERM"]);
      target.kill(signal);
    },
    log: (message) => logs.push(message),
    relay: {
      stdout: (line) => output.push(line),
      stderr: (chunk) => output.push(String(chunk)),
    },
    startTimeoutMs: options.startTimeoutMs ?? 2_000,
    registerTimeoutMs: options.registerTimeoutMs ?? 2_000,
    stopTimeoutMs: options.stopTimeoutMs ?? 2_000,
  });
  t.after(() => supervisor.stop());
  /** Replaces the process the next `start()` spawns. */
  function respawn() {
    child = fakeChild();
    return child;
  }
  /** Feeds the two listening lines; the bridge may report a non-loopback gateway. */
  function ready({ bridge = "http://127.0.0.1:8790", control = "http://127.0.0.1:8787" } = {}) {
    child.stdout.write(`supervisor: listening on ${control}\n`);
    child.stdout.write(` INFO neha::supervisor the local Supervisor is listening\n`);
    child.stdout.write(`supervisor: bridge listening on ${bridge}\n`);
  }
  return { supervisor, calls, logs, output, ready, respawn, child: () => child };
}

test("the command line keeps every listener on this machine and carries no token", () => {
  const linux = supervisorArgs({ platform: "linux" });
  assert.deepEqual(linux, ["supervisor", "--bind", "127.0.0.1:0", "--bridge-port", "0"]);
  // Linux passes no bridge address: the Supervisor binds the Docker bridge
  // gateway itself, where a Worker on that network can reach the bridge.
  assert.equal(linux.includes("--bridge-bind"), false);
  // A process listing is readable by other local accounts, and this token can
  // delete and reset Computers, so it never reaches argv.
  assert.equal(linux.includes("--token"), false);

  for (const platform of ["darwin", "win32"]) {
    const elsewhere = supervisorArgs({ platform, bridgePort: 8790 });
    assert.deepEqual(elsewhere, [
      "supervisor", "--bind", "127.0.0.1:0", "--bridge-bind", "127.0.0.1",
      "--bridge-port", "8790",
    ]);
    assert.equal(JSON.stringify(elsewhere).includes(TOKEN), false);
  }
  assert.equal(supervisorArgs({ platform: "darwin" }).includes("0.0.0.0"), false);
});

test("the two listening lines are read and nothing else is", () => {
  assert.deepEqual(parseSupervisorLine("supervisor: listening on http://127.0.0.1:40001"), {
    listening: "http://127.0.0.1:40001",
  });
  assert.deepEqual(parseSupervisorLine("supervisor: bridge listening on http://172.29.0.1:40002\r\n"), {
    bridge: "http://172.29.0.1:40002",
  });
  assert.equal(parseSupervisorLine(" INFO neha::supervisor supervisor: listening on http://x"), null);
  assert.equal(parseSupervisorLine("supervisor: the Docker daemon did not answer"), null);
  assert.equal(parseSupervisorLine(""), null);
});

test("the token is 32 random bytes in the URL-safe alphabet", () => {
  assert.equal(TOKEN_BYTES, 32);
  assert.match(generateToken(), /^[A-Za-z0-9_-]{43}$/);
  assert.notEqual(generateToken(), generateToken());
  assert.equal(generateToken((bytes) => Buffer.alloc(bytes, 0)), "A".repeat(43));
});

test("start waits for both listening lines and points the Space at them", async (t) => {
  const h = harness(t, { platform: "darwin" });
  assert.equal(h.supervisor.isActive(), false);
  assert.equal(h.supervisor.isRunning(), false);
  assert.deepEqual(h.supervisor.spaceEnv(), {});
  await assert.rejects(h.supervisor.registerSpace(7337), /not running/);

  const starting = h.supervisor.start(BIN, { DOCKER_HOST: "unix:///tmp/docker.sock" });
  // The process exists before it answers: the shell owes a stop either way.
  assert.equal(h.supervisor.isActive(), true);
  assert.equal(h.supervisor.isRunning(), false);
  assert.deepEqual(h.supervisor.spaceEnv(), {});
  h.ready({ bridge: "http://127.0.0.1:40002", control: "http://127.0.0.1:40001" });
  assert.deepEqual(await starting, { supervisorPort: 40001, bridgePort: 40002 });

  const [, binary, args, spawnOptions] = h.calls.find(([name]) => name === "spawn");
  assert.equal(binary, BIN);
  assert.equal(args.some((arg) => arg.includes(TOKEN)), false, "the token is not an argument");
  assert.equal(args.includes("--token"), false);
  assert.equal(spawnOptions.env.NEHA_SUPERVISOR_TOKEN, TOKEN);
  assert.equal(spawnOptions.env.DOCKER_HOST, "unix:///tmp/docker.sock");
  assert.deepEqual([spawnOptions.stdio, spawnOptions.windowsHide], [["ignore", "pipe", "pipe"], true]);
  assert.equal(h.calls.find(([name]) => name === "randomBytes")[1], 32);

  assert.equal(h.supervisor.isRunning(), true);
  assert.deepEqual(h.supervisor.spaceEnv(), {
    NEHA_WORKER_SUPERVISOR_URL: "http://127.0.0.1:40001",
    NEHA_WORKER_SUPERVISOR_TOKEN: TOKEN,
    NEHA_BOT_SPACE_URL: `http://${BRIDGE_HOST}:40002`,
    NEHA_BOT_HOST: "localhost",
  });
  // The token reaches the child's environment, never argv, a log, or a relayed line.
  const logged = [...h.logs, ...h.output].join("\n");
  assert.equal(logged.includes(TOKEN), false, logged);
  assert.match(logged, /listening on http:\/\/127\.0\.0\.1:40001; its bridge port is 40002/);

  await assert.rejects(h.supervisor.start(BIN), /already started/);
});

test("registration names the bridge from a Worker's side and the Space from loopback", async (t) => {
  const h = harness(t);
  const starting = h.supervisor.start(BIN);
  h.ready({ bridge: "http://172.29.0.1:40002" });
  await starting;
  await h.supervisor.registerSpace(7337);

  const [url, init] = h.calls.find(([name]) => name === "fetch").slice(1);
  assert.equal(url, "http://127.0.0.1:8787/v1/local-space");
  assert.equal(init.method, "PUT");
  assert.equal(init.headers.authorization, `Bearer ${TOKEN}`);
  assert.equal(init.headers["content-type"], "application/json");
  assert.deepEqual(JSON.parse(init.body), {
    url: `http://${BRIDGE_HOST}:40002`,
    host: "localhost:7337",
  });
  assert.equal(init.redirect, "error");
  assert.equal(init.signal.aborted, false);
});

test("a refused registration is a failure", async (t) => {
  const h = harness(t, { fetch: async () => new Response("bad", { status: 400 }) });
  const starting = h.supervisor.start(BIN);
  h.ready();
  await starting;
  await assert.rejects(h.supervisor.registerSpace(7337), /refused the Space registration \(400\)/);
  await assert.rejects(h.supervisor.registerSpace(0), /named no port/);
  await assert.rejects(h.supervisor.registerSpace("https://localhost:7337"), /named no port/);
});

test("a registration nobody answers fails within its limit", async (t) => {
  const h = harness(t, {
    registerTimeoutMs: 20,
    fetch: (_url, init) => new Promise((_resolve, reject) => {
      init.signal.addEventListener("abort", () => reject(init.signal.reason), { once: true });
    }),
  });
  const starting = h.supervisor.start(BIN);
  h.ready();
  await starting;
  await assert.rejects(h.supervisor.registerSpace(7337));
});

test("a Supervisor that refuses to start is stopped and leaves nothing running", async (t) => {
  const h = harness(t);
  const starting = h.supervisor.start(BIN);
  const rejection = assert.rejects(starting, /exited before it was ready \(2\)/);
  h.child().stderr.write("supervisor: no Docker-compatible engine answered\n");
  h.child().exitCode = 2;
  h.child().emit("exit", 2, null);
  await rejection;
  assert.equal(h.supervisor.isActive(), false);
  assert.equal(h.supervisor.isRunning(), false);
  assert.deepEqual(h.supervisor.spaceEnv(), {});
  assert.equal(h.calls.some(([name]) => name === "killTree"), false, "an exited process is not killed again");
  assert.equal(h.logs.join("\n").includes(TOKEN), false);
});

test("a spawn failure or a silent Supervisor fails the start and stops the process", async (t) => {
  const failed = harness(t, { spawnError: true });
  await assert.rejects(failed.supervisor.start(BIN), /spawn ENOENT/);
  assert.equal(failed.supervisor.isActive(), false);

  const silent = harness(t, { startTimeoutMs: 15 });
  const starting = silent.supervisor.start(BIN);
  silent.child().stdout.write("supervisor: listening on http://127.0.0.1:40001\n");
  await assert.rejects(starting, /did not print its listening lines in time/);
  assert.equal(silent.supervisor.isActive(), false);
  assert.equal(silent.supervisor.isRunning(), false);
  assert.deepEqual(silent.supervisor.spaceEnv(), {});
  await assert.rejects(silent.supervisor.registerSpace(7337), /not running/);
  await silent.supervisor.stop();

  // The bridge line alone names no control API, so the Space waits for the other.
  const half = harness(t);
  const waiting = half.supervisor.start(BIN);
  half.child().stdout.write("supervisor: bridge listening on http://127.0.0.1:40002\n");
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(half.supervisor.isRunning(), false);
  half.child().exitCode = 1;
  half.child().emit("exit", 1, null);
  await assert.rejects(waiting, /exited before it was ready \(1\)/);
});

test("a Supervisor that exits on its own stops being a service", async (t) => {
  const h = harness(t);
  const starting = h.supervisor.start(BIN);
  h.ready();
  await starting;
  assert.equal(h.supervisor.isActive(), true);
  h.child().exitCode = 1;
  h.child().emit("exit", 1, null);
  assert.equal(h.supervisor.isActive(), false);
  assert.equal(h.supervisor.isRunning(), false);
  assert.deepEqual(h.supervisor.spaceEnv(), {});
  await h.supervisor.stop();
});

test("stop ends the process once, waits for it, and is safe to repeat", async (t) => {
  const h = harness(t);
  const starting = h.supervisor.start(BIN);
  h.ready();
  await starting;
  const child = h.child();

  const first = h.supervisor.stop();
  const second = h.supervisor.stop();
  assert.equal(first, second, "a concurrent stop shares one task");
  assert.equal(h.supervisor.isActive(), true, "the stop is owed until the process closes");
  await first;
  assert.equal(h.supervisor.isActive(), false);
  assert.equal(h.supervisor.isRunning(), false);
  assert.deepEqual(h.supervisor.spaceEnv(), {});
  await h.supervisor.stop();
  await h.supervisor.stop();
  assert.deepEqual(child.signals, ["SIGTERM"]);
  assert.deepEqual(h.calls.filter(([name]) => name === "killTree"), [["killTree", "SIGTERM"]]);
  await assert.rejects(h.supervisor.registerSpace(7337), /not running/);
});

test("a Supervisor that ignores the term signal is killed after the grace period", async (t) => {
  const h = harness(t, { ignoresTerm: true, stopTimeoutMs: 20 });
  const starting = h.supervisor.start(BIN);
  h.ready();
  await starting;
  await h.supervisor.stop();
  assert.deepEqual(h.child().signals, ["SIGTERM", "SIGKILL"]);
  assert.equal(h.supervisor.isActive(), false);
  assert.match(h.logs.join("\n"), /did not stop in time/);
});

test("a new Supervisor starts after the previous one stopped", async (t) => {
  const h = harness(t);
  const first = h.supervisor.start(BIN);
  h.ready({ control: "http://127.0.0.1:40001", bridge: "http://127.0.0.1:40002" });
  await first;
  await h.supervisor.stop();

  h.respawn();
  const second = h.supervisor.start(BIN);
  h.ready({ control: "http://127.0.0.1:40003", bridge: "http://127.0.0.1:40004" });
  assert.deepEqual(await second, { supervisorPort: 40003, bridgePort: 40004 });
  assert.equal(h.supervisor.spaceEnv().NEHA_WORKER_SUPERVISOR_URL, "http://127.0.0.1:40003");

  // The next registration names the new bridge and the new Space port, so a
  // Worker rebuilt on this start reaches this Space, not the previous one.
  await h.supervisor.registerSpace(7444);
  const [url, init] = h.calls.find(([name]) => name === "fetch").slice(1);
  assert.equal(url, "http://127.0.0.1:40003/v1/local-space");
  assert.deepEqual(JSON.parse(init.body), {
    url: `http://${BRIDGE_HOST}:40004`,
    host: "localhost:7444",
  });
});
