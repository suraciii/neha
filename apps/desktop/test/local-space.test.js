// The Local Space start plan, its failure classification, and the Remote
// Access restart rule.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { PassThrough } = require("node:stream");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { portConflict, spaceLaunch } = require("../src/local-space");
const {
  emptyModel,
  emptyRemoteAccess,
  serialize,
  validateRemoteAccess,
  withLocal,
  withRemoteAccess,
} = require("../src/selection");
const { fakePid, loadMain: loadMainHarness, flush } = require("./support/main-harness");

// Synthetic Space pids used by the fake children below. The harness keeps a
// kill aimed at these numbers from reaching a real process on the runner.
for (const pid of [1, 2, 9]) fakePid(pid);

// These tests own the Local Space child, not its Computer watcher. Opening the
// Space now always resumes this computer; stub the watcher so its login poll
// does not keep the test process alive.
function loadMain(t, options) {
  const main = loadMainHarness(t, options);
  vm.runInContext("resumeLocalComputer = () => {};", main.context);
  return main;
}

const ENABLED_ORIGIN = "https://my-pc.tailnet.ts.net";
const RELAY_ORIGIN = "https://relay.example.com";

function setModel(main, model) {
  main.context.__model = model;
  vm.runInContext("model = __model;", main.context);
}

/** Writes the fenced token file a relay child start expects. */
function writeRelayTokenFile(main, token = "invite-token") {
  const file = path.join(main.home, "space", "host", "relay-token");
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${token}\n`, { mode: 0o600 });
  return file;
}

function enabled(overrides = {}) {
  return {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: ENABLED_ORIGIN,
    ...overrides,
  };
}

function relay(overrides = {}) {
  return {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "relay",
    relayUrl: RELAY_ORIGIN,
    ...overrides,
  };
}

test("Remote Access pins the port and injects the canonical proxy environment", () => {
  const launch = spaceLaunch(
    enabled({
      externalOrigin: "https://my-pc.tailnet.ts.net/",
      port: 7337,
      trustedProxies: "127.0.0.1,::1",
    }),
    "/ui",
  );
  assert.deepEqual(launch.args, ["serve", "--port", "7337", "--ui", "/ui"]);
  assert.deepEqual(launch.env, {
    NEHA_PUBLIC_URL: "https://my-pc.tailnet.ts.net",
    NEHA_TRUSTED_PROXIES: "127.0.0.1,::1",
  });
});

test("an empty trusted-proxy list reaches the Space as an empty list", () => {
  const launch = spaceLaunch(enabled({ trustedProxies: "" }), "/ui");
  assert.equal(launch.env.NEHA_TRUSTED_PROXIES, "");
  assert.equal("NEHA_TRUSTED_PROXIES" in spaceLaunch(emptyRemoteAccess(), "/ui").env, false);
});

test("Relay Remote Access keeps the random port, passes the relay and token file, and injects no environment", () => {
  const launch = spaceLaunch(
    relay({ relayUrl: "https://relay.example.com/" }),
    "/ui",
    "/data/relay-token",
  );
  assert.deepEqual(launch.args, [
    "serve",
    "--port",
    "0",
    "--ui",
    "/ui",
    "--relay",
    "https://relay.example.com",
    "--relay-token-file",
    "/data/relay-token",
  ]);
  assert.deepEqual(launch.env, {});
  // A disabled record ignores relay fields and needs no token file.
  assert.deepEqual(spaceLaunch({ ...relay(), enabled: false }, "/ui"), {
    args: ["serve", "--port", "0", "--ui", "/ui"],
    env: {},
  });
  // A legacy enabled record without a mode used the proxy launch rules.
  const legacy = {
    enabled: true,
    externalOrigin: ENABLED_ORIGIN,
    port: 7443,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
  };
  assert.deepEqual(spaceLaunch(legacy, "/ui").args, ["serve", "--port", "7443", "--ui", "/ui"]);
});

test("Relay Remote Access needs a valid relay origin and a token file path", () => {
  for (const relayUrl of [
    "",
    "http://relay.example.com",
    "https://localhost",
    "https://127.0.0.1",
    "https://relay.example.com/path",
  ]) {
    assert.throws(
      () => spaceLaunch(relay({ relayUrl }), "/ui", "/data/relay-token"),
      /relay/,
      relayUrl,
    );
  }
  for (const file of [undefined, "", "   ", 42, null]) {
    assert.throws(() => spaceLaunch(relay(), "/ui", file), /relay token/, String(file));
  }
});

test("Remote Access off keeps the random port and injects nothing", () => {
  for (const remoteAccess of [
    undefined,
    emptyRemoteAccess(),
    { ...emptyRemoteAccess(), enabled: false },
  ]) {
    assert.deepEqual(spaceLaunch(remoteAccess, "/ui"), {
      args: ["serve", "--port", "0", "--ui", "/ui"],
      env: {},
    });
  }
});

test("Remote Access never falls back to a random port when enabled", () => {
  for (const port of [undefined, 0, 80, 1023, 65536, 7337.5, "7337", Number.NaN]) {
    assert.throws(() => spaceLaunch(enabled({ port }), "/ui"), /port/, String(port));
  }
  for (const port of [1024, 7337, 65535]) {
    const launch = spaceLaunch(enabled({ port }), "/ui");
    assert.equal(launch.args[2], String(port));
    assert.notEqual(launch.args[2], "0");
  }
});

test("Remote Access refuses an address the Space would refuse", () => {
  for (const externalOrigin of [
    "",
    "http://my-pc.tailnet.ts.net",
    "https://my-pc.tailnet.ts.net/chat",
    "https://user:secret@my-pc.tailnet.ts.net",
    "https://localhost",
    "https://127.0.0.1:8443",
  ]) {
    assert.throws(() => spaceLaunch(enabled({ externalOrigin }), "/ui"), String(externalOrigin));
  }
  // The validated form is exactly what the Space receives.
  const validated = validateRemoteAccess(enabled());
  assert.equal(validated.ok, true);
  assert.equal(spaceLaunch(validated.config, "/ui").env.NEHA_PUBLIC_URL, ENABLED_ORIGIN);
});

test("only a real port collision is recognized, never another bind failure", () => {
  for (const stderr of [
    "Error: Address already in use (os error 98)",
    "thread 'main' panicked: EADDRINUSE",
    "Error: Only one usage of each socket address (protocol/network address/port) is normally permitted. (os error 10048)",
    "WSAEADDRINUSE",
  ]) {
    assert.equal(portConflict(stderr, null), true, stderr);
  }
  assert.equal(portConflict("", "EADDRINUSE"), true);
  // Permission and unavailable-address failures are bind failures too, but
  // they are not collisions and must not claim the port is in use.
  for (const stderr of [
    "cannot bind 127.0.0.1:7337: Permission denied (os error 13)",
    "failed to bind to 10.0.0.9:7337: Cannot assign requested address (os error 99)",
    "the Space exited before it was ready (1)",
  ]) {
    assert.equal(portConflict(stderr, null), false, stderr);
  }
  assert.equal(portConflict(undefined, undefined), false);
});

// ---------------------------------------------------------------- spawning ---

/** A spawned Space with streams but no real process behind it. */
function fakeStartChild() {
  const child = new EventEmitter();
  child.pid = fakePid(4242);
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = () => {
    child.killed = true;
    child.exitCode = 0;
    setImmediate(() => child.emit("close", 0, null));
  };
  return child;
}

/** Loads the shell with one fake Space child and records its spawn. */
function spawningShell(t, options = {}) {
  const child = fakeStartChild();
  const spawns = [];
  const main = loadMain(t, {
    ...options,
    childProcess: {
      spawn: (command, args, options) => {
        spawns.push({ command, args, options });
        return child;
      },
    },
  });
  return { child, main, spawns };
}

/** Whether a pending promise has not settled after one event-loop turn. */
async function pending(promise) {
  const state = await Promise.race([
    promise.then(
      () => "settled",
      () => "settled",
    ),
    new Promise((resolve) => setImmediate(() => resolve("pending"))),
  ]);
  return state === "pending";
}

test("a stderr collision printed before exit shows the dialog only after close", async (t) => {
  const { child, main, spawns } = spawningShell(t);
  setModel(main, withRemoteAccess(emptyModel(), enabled({ port: 7443 })));
  let settingsOpened = 0;
  main.context.__openSettings = () => {
    settingsOpened += 1;
  };
  vm.runInContext("showRemoteAccessSettings = () => __openSettings();", main.context);
  main.setDialogResponse(1);
  const starting = vm.runInContext("startSpace()", main.context);
  const outcome = starting.then(
    () => "resolved",
    (error) => error,
  );

  child.stderr.write("Error: Address already in use (os error 98)\n");
  await flush();
  assert.equal(await pending(outcome), true, "the shell waits for the complete diagnostic");
  assert.equal(main.dialogs.length, 0);

  child.exitCode = 1;
  child.emit("exit", 1, null);
  await flush();
  assert.equal(await pending(outcome), true, "exit alone is not the end of stderr");
  assert.equal(main.dialogs.length, 0);

  child.emit("close", 1, null);
  const error = await outcome;
  assert.equal(error.portConflict, true);
  assert.equal(spawns.length, 1);
  assert.deepEqual(spawns[0].args.slice(1, 5), ["serve", "--port", "7443", "--ui"]);
  assert.equal(spawns[0].options.env.NEHA_PUBLIC_URL, ENABLED_ORIGIN);
  assert.equal(spawns[0].options.env.NEHA_TRUSTED_PROXIES, "127.0.0.1,::1");

  const dialog = main.dialogs.at(-1);
  assert.equal(dialog.message, "Port 7443 is already in use. Remote Access needs this port.");
  assert.equal(dialog.buttons[0], "Not now");
  assert.equal(dialog.buttons[1], "Open Remote Access settings");
  assert.equal(dialog.noLink, true);
  assert.equal(dialog.cancelId, 0);
  assert.equal(dialog.defaultId, 1);
  await flush();
  assert.equal(settingsOpened, 1, "the action button opens Remote Access settings");
});

test("a collision printed after exit is classified from the drained stderr", async (t) => {
  const { child, main } = spawningShell(t);
  setModel(main, withRemoteAccess(emptyModel(), enabled({ port: 7443 })));
  const starting = vm.runInContext("startSpace()", main.context);
  const outcome = starting.then(
    () => "resolved",
    (error) => error,
  );

  child.exitCode = 1;
  child.emit("exit", 1, null);
  await flush();
  assert.equal(await pending(outcome), true);

  // Windows' WSAEADDRINUSE wording arrives after the exit line.
  child.stderr.write(
    "Error: Only one usage of each socket address is normally permitted. (os error 10048)\n",
  );
  await flush();
  assert.equal(await pending(outcome), true);
  assert.equal(main.dialogs.length, 0);

  child.emit("close", 1, null);
  const error = await outcome;
  assert.equal(error.portConflict, true);
  assert.equal(main.dialogs.length, 1);
});

test("a permission bind failure is a normal start failure, not a port dialog", async (t) => {
  const { child, main } = spawningShell(t);
  setModel(main, withRemoteAccess(emptyModel(), enabled({ port: 7443 })));
  const starting = vm.runInContext("startSpace()", main.context);
  child.stderr.write("the deployment cannot start: Permission denied (os error 13)\n");
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  const error = await starting.then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.equal(error.portConflict, undefined);
  assert.equal(main.dialogs.length, 0, "a permission failure never claims the port is taken");
});

test("a Remote Access off start asks for a random port and clears every inherited proxy variable", async (t) => {
  const { child, main, spawns } = spawningShell(t);
  const inherited = {
    NEHA_PUBLIC_URL: "https://stale.example",
    NEHA_TRUSTED_PROXIES: "10.0.0.1",
    NEHA_DOMAIN: "stale.example",
    NEHA_MULTI_SPACE: "1",
    NEHA_RELAY_URL: "https://relay.example.com",
    NEHA_RELAY_TOKEN: "stale-relay-token",
  };
  Object.assign(main.context.process.env, inherited);
  const starting = vm.runInContext("startSpace()", main.context);
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await starting.catch(() => {});
  assert.deepEqual(spawns[0].args.slice(1, 5), ["serve", "--port", "0", "--ui"]);
  for (const name of Object.keys(inherited)) {
    assert.equal(spawns[0].options.env[name], undefined, name);
  }
  assert.deepEqual(
    JSON.parse(JSON.stringify(vm.runInContext("remoteAccessStatus()", main.context))),
    {
      enabled: false,
      mode: "relay",
      relayUrl: "",
      port: 7337,
      hasLocalSpace: false,
      relayStatus: null,
      relayProbeStatus: null,
    },
    "the menu still says Remote Access is off",
  );
  assert.equal(main.dialogs.length, 0);
});

test("a relay start passes the saved token file path and reports connecting on spawn", async (t) => {
  const { child, main, spawns } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  Object.assign(main.context.process.env, {
    NEHA_PUBLIC_URL: "https://stale.example",
    NEHA_TRUSTED_PROXIES: "10.0.0.1",
    NEHA_RELAY_URL: "https://stale-relay.example.com",
    NEHA_RELAY_TOKEN: "stale-relay-token",
  });
  const starting = vm.runInContext("startSpace()", main.context);
  assert.equal(spawns.length, 1);
  assert.deepEqual(spawns[0].args.slice(1, 5), ["serve", "--port", "0", "--ui"]);
  assert.equal(
    spawns[0].args[5],
    vm.runInContext("uiDir()", main.context),
    "the client build directory stays one argument",
  );
  assert.deepEqual(spawns[0].args.slice(6), [
    "--relay",
    RELAY_ORIGIN,
    "--relay-token-file",
    path.join(main.home, "space", "host", "relay-token"),
  ]);
  for (const name of [
    "NEHA_PUBLIC_URL",
    "NEHA_TRUSTED_PROXIES",
    "NEHA_RELAY_URL",
    "NEHA_RELAY_TOKEN",
  ]) {
    assert.equal(spawns[0].options.env[name], undefined, name);
  }
  const computer = vm.runInContext("computerEnv()", main.context);
  assert.equal(computer.NEHA_RELAY_URL, undefined, "the daemon does not inherit the relay URL");
  assert.equal(computer.NEHA_RELAY_TOKEN, undefined, "the daemon does not inherit the relay token");
  const view = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view.running, true);
  assert.equal(view.relayStatus, "connecting");
  assert.equal(view.relayOrigin, null);
  assert.equal(view.relayLatencyMs, null);
  assert.equal(view.hasRelayToken, true, "a prepared token file is reported as a boolean");

  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await starting.catch(() => {});
});

test("a cold start migrates a legacy token before launching a saved relay Space", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-cold-relay-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const legacy = path.join(home, "relay-token");
  const fenced = path.join(home, "space", "host", "relay-token");
  const child = fakeStartChild();
  const spawns = [];
  const main = loadMain(t, {
    home,
    childProcess: {
      spawn: (command, args, options) => {
        spawns.push({
          command,
          args,
          options,
          migratedAtSpawn: fs.existsSync(fenced),
          legacyAtSpawn: fs.existsSync(legacy),
        });
        return child;
      },
    },
  });
  const model = withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay());
  fs.writeFileSync(
    path.join(home, "desktop-space.json"),
    JSON.stringify(serialize(model), null, 2),
  );
  fs.writeFileSync(legacy, "legacy-invite-token\n", { mode: 0o600 });
  // A cold start reads the saved model without any Remote Access view or save
  // running first.
  vm.runInContext("model = readModel();", main.context);
  assert.equal(fs.existsSync(fenced), false, "nothing has migrated before the start");
  vm.runInContext("READY_GRACE_MS = 0;", main.context);

  const starting = vm.runInContext("startSpace()", main.context);
  assert.equal(spawns.length, 1, "the saved relay Space starts on the cold launch");
  assert.equal(spawns[0].migratedAtSpawn, true, "the token exists before the child starts");
  assert.equal(spawns[0].legacyAtSpawn, false, "the legacy file is gone before the child starts");
  assert.deepEqual(spawns[0].args.slice(6), [
    "--relay",
    RELAY_ORIGIN,
    "--relay-token-file",
    fenced,
  ]);
  assert.equal(fs.readFileSync(fenced, "utf8"), "legacy-invite-token\n");
  if (process.platform !== "win32") {
    assert.equal(fs.statSync(fenced).mode & 0o777, 0o600);
  }
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  const view = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view.running, true);
  assert.equal(view.relayStatus, "connecting");
  assert.equal(view.hasRelayToken, true);
  assert.equal(JSON.stringify(view).includes("legacy-invite-token"), false);
  assert.equal(
    main.logLines.some((line) => line.includes("legacy-invite-token")),
    false,
  );
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
});

test("a relay start without a saved token fails clearly instead of using a missing file", async (t) => {
  const { main, spawns } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  const error = await vm.runInContext("startSpace()", main.context).then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.match(error.message, /invite token/i);
  assert.equal(spawns.length, 0, "no relay child starts without a token file");
  assert.equal(vm.runInContext("server", main.context), undefined);
});

test("a relay start fails clearly when the legacy token cannot be migrated", async (t) => {
  const failingFs = new Proxy(fs, {
    get(target, property) {
      if (property === "renameSync") {
        return (from, to) => {
          if (String(from).includes(".relay-token-")) {
            throw Object.assign(new Error("rename failed"), { code: "ENOSPC" });
          }
          return target.renameSync(from, to);
        };
      }
      const value = Reflect.get(target, property, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
  const child = fakeStartChild();
  const spawns = [];
  const main = loadMain(t, {
    fs: failingFs,
    childProcess: {
      spawn: (command, args, options) => {
        spawns.push({ command, args, options });
        return child;
      },
    },
  });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  const legacy = path.join(main.home, "relay-token");
  fs.writeFileSync(legacy, "legacy-invite-token\n", { mode: 0o600 });
  const error = await vm.runInContext("startSpace()", main.context).then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.match(error.message, /invite token/i);
  assert.equal(spawns.length, 0, "no relay child starts from a failed migration");
  assert.equal(fs.existsSync(legacy), true, "the old token survives the failed migration");
  assert.equal(fs.existsSync(path.join(main.home, "space", "host", "relay-token")), false);
  assert.equal(
    main.logLines.some((line) => line.includes("legacy-invite-token")),
    false,
  );
});

test("a relay start refuses while the legacy token cannot be removed and succeeds once fixed", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-legacy-rm-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const legacy = path.join(home, "relay-token");
  const fenced = path.join(home, "space", "host", "relay-token");
  const state = { fail: true };
  const guardedFs = new Proxy(fs, {
    get(target, property) {
      if (property === "rmSync") {
        return (file, options) => {
          if (state.fail && String(file) === legacy) {
            throw Object.assign(new Error("legacy token is locked"), { code: "EPERM" });
          }
          return target.rmSync(file, options);
        };
      }
      const value = Reflect.get(target, property, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
  const child = fakeStartChild();
  const spawns = [];
  const main = loadMain(t, {
    home,
    fs: guardedFs,
    childProcess: {
      spawn: (command, args, options) => {
        spawns.push({ command, args, options });
        return child;
      },
    },
  });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  fs.writeFileSync(legacy, "legacy-invite-token\n", { mode: 0o600 });
  const error = await vm.runInContext("startSpace()", main.context).then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.match(error.message, /legacy|old location/i);
  assert.equal(spawns.length, 0, "no relay child starts while the old copy remains");
  assert.equal(fs.existsSync(legacy), true);
  assert.equal(
    fs.readFileSync(fenced, "utf8"),
    "legacy-invite-token\n",
    "the fenced copy is kept so the token is not lost",
  );

  state.fail = false;
  vm.runInContext("READY_GRACE_MS = 0;", main.context);
  const starting = vm.runInContext("startSpace()", main.context);
  assert.equal(spawns.length, 1, "the retry starts once the old copy can be removed");
  assert.deepEqual(spawns[0].args.slice(-2), ["--relay-token-file", fenced]);
  assert.equal(fs.existsSync(legacy), false);
  assert.equal(fs.readFileSync(fenced, "utf8"), "legacy-invite-token\n");
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  assert.equal(vm.runInContext("Boolean(server)", main.context), true);
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
});

test("relay stdout connects, probes health, broadcasts latency, and resets on close", async (t) => {
  const calls = [];
  let releaseProbe;
  const probeGate = new Promise((resolve) => {
    releaseProbe = resolve;
  });
  const fetch = async (url, options) => {
    calls.push({ url, options });
    await probeGate;
    return new Response("ok", { status: 200 });
  };
  const { child, main } = spawningShell(t, { fetch });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  const launcherSent = [];
  main.context.__launcherSent = launcherSent;
  vm.runInContext(
    `
      READY_GRACE_MS = 0;
      launcherView = {
        webContents: {
          isDestroyed: () => false,
          send: (...args) => __launcherSent.push(args),
        },
      };
    `,
    main.context,
  );
  const starting = vm.runInContext("startSpace()", main.context);
  const view = () =>
    JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.deepEqual(
    launcherSent.map(([channel, pushed]) => [channel, pushed.relayStatus]),
    [[CHANNELS.remoteAccessChanged, "connecting"]],
  );
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;

  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  const connected = view();
  assert.equal(connected.relayStatus, "connected");
  assert.equal(connected.relayOrigin, "https://abc.relay.example.com");
  assert.equal(connected.relayLatencyMs, null);
  assert.equal(connected.relayProbeStatus, "probing");
  assert.equal(connected.relayProbeReason, null);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, "https://abc.relay.example.com/healthz");
  assert.equal(calls[0].options.redirect, "manual");
  const connectedPush = launcherSent.at(-1);
  assert.equal(connectedPush[0], CHANNELS.remoteAccessChanged);
  assert.equal(connectedPush[1].relayStatus, "connected");
  assert.equal(connectedPush[1].relayLatencyMs, null, "connected broadcasts before the probe");
  assert.equal(connectedPush[1].relayProbeStatus, "probing");

  releaseProbe();
  await flush();
  await flush();
  const probed = view();
  assert.equal(probed.relayStatus, "connected");
  assert.equal(probed.relayOrigin, "https://abc.relay.example.com");
  assert.ok(Number.isInteger(probed.relayLatencyMs) && probed.relayLatencyMs >= 0);
  assert.equal(probed.relayProbeStatus, "ok");
  assert.equal(probed.relayProbeReason, null);
  assert.equal(launcherSent.at(-1)[1].relayLatencyMs, probed.relayLatencyMs);

  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
  assert.equal(view().relayStatus, null, "a closed child clears the relay state");
  assert.equal(view().relayProbeStatus, null);
  assert.equal(view().relayProbeReason, null);
  // If a later child is already recorded before it reports, no old status leaks.
  vm.runInContext("server = {};", main.context);
  assert.equal(view().relayStatus, null);
});

test("relay status changes discard a stale probe, keep auth_failed visible, and log only a safe failure reason", async (t) => {
  let releaseFirst;
  let releaseSecond;
  const firstGate = new Promise((resolve) => {
    releaseFirst = resolve;
  });
  const secondGate = new Promise((resolve) => {
    releaseSecond = resolve;
  });
  let probeCalls = 0;
  const fetch = async () => {
    probeCalls += 1;
    if (probeCalls === 1) {
      await firstGate;
      throw Object.assign(new Error("connect failed token=super-secret"), {
        code: "CERT_HAS_EXPIRED",
      });
    }
    await secondGate;
    return new Response("ok", { status: 200 });
  };
  const { child, main } = spawningShell(t, { fetch });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  vm.runInContext("READY_GRACE_MS = 0;", main.context);
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;

  const view = () =>
    JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  child.stdout.write("Relay status: connected https://first.relay.example.com\n");
  await flush();
  assert.equal(view().relayStatus, "connected");
  // A failed probe while still connected keeps the connection and logs only
  // the safe class, never raw error text that could name a secret.
  releaseFirst();
  await flush();
  await flush();
  assert.equal(probeCalls, 1);
  assert.equal(view().relayStatus, "connected");
  assert.equal(view().relayLatencyMs, null);
  assert.equal(view().relayProbeStatus, "failed");
  assert.equal(view().relayProbeReason, "tls");
  assert.equal(
    main.logLines.some((line) => /relay health probe failed: tls/.test(line)),
    true,
  );
  assert.equal(
    main.logLines.some((line) => /super-secret|token=/.test(line)),
    false,
    "a failed probe never logs raw error text",
  );

  // A newer connection state invalidates the previous connection's probe.
  child.stdout.write("Relay status: connected https://second.relay.example.com\n");
  await flush();
  assert.equal(probeCalls, 2);
  child.stdout.write("Relay status: disconnected\n");
  await flush();
  assert.equal(view().relayStatus, "disconnected");
  assert.equal(view().relayOrigin, null);
  assert.equal(view().relayLatencyMs, null);
  assert.equal(view().relayProbeStatus, null);
  assert.equal(view().relayProbeReason, null);

  // The second connection's probe lands after disconnect and must be dropped.
  releaseSecond();
  await flush();
  await flush();
  assert.equal(view().relayStatus, "disconnected");
  assert.equal(view().relayLatencyMs, null);
  assert.equal(view().relayProbeStatus, null);
  assert.equal(view().relayProbeReason, null);

  child.stdout.write("Relay status: auth_failed\n");
  await flush();
  assert.equal(view().relayStatus, "auth_failed");
  assert.equal(view().relayOrigin, null);
  assert.equal(view().relayLatencyMs, null);
  assert.equal(view().relayProbeStatus, null);
  assert.equal(view().relayProbeReason, null);
  assert.equal(view().running, true, "auth_failed does not terminate the serve child");

  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
});

test("a relay child that prints a port collision is never classified as a pinned-port conflict", async (t) => {
  const { child, main } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  const starting = vm.runInContext("startSpace()", main.context);
  child.stderr.write("Error: Address already in use (os error 98)\n");
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  const error = await starting.then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.equal(error.portConflict, undefined);
  assert.equal(main.dialogs.length, 0);
});

test("two callers share the one Local Space start in flight", async (t) => {
  const main = loadMain(t);
  let starts = 0;
  main.context.__start = () => {
    starts += 1;
    return starts;
  };
  vm.runInContext(
    `
      startSpace = async () => {
        const pid = __start();
        await new Promise((resolve) => setImmediate(resolve));
        return { child: { pid }, listening: "http://127.0.0.1:7337", setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-abc.localhost:7337";
    `,
    main.context,
  );
  const [first, second] = await Promise.all([
    vm.runInContext("ensureLocalSpace()", main.context),
    vm.runInContext("ensureLocalSpace()", main.context),
  ]);
  assert.equal(starts, 1, "the second caller joins the first start");
  assert.equal(first, "http://neha-abc.localhost:7337/");
  assert.equal(second, first);
});

test("a Space start without a listening address closes its child and fails clearly", async (t) => {
  const main = loadMain(t);
  const child = fakeStartChild();
  main.context.__child = child;
  main.context.__kills = 0;
  vm.runInContext(
    `
      startSpace = async () => {
        server = __child;
        return { child: __child, listening: undefined, setup: undefined, browser: undefined };
      };
      // Stop the child through its own kill hook so the close path stays
      // platform-independent: on Windows the shell otherwise shells out to
      // taskkill, which the harness turns into a no-op for a synthetic pid.
      killTree = (target) => {
        __kills += 1;
        target.kill();
      };
    `,
    main.context,
  );
  const error = await vm.runInContext("ensureLocalSpace()", main.context).then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.match(error.message, /listening address/);
  assert.equal(main.context.__kills, 1, "the child is closed through the shell's kill path");
  assert.equal(child.killed, true, "the child that never printed an address is closed");
  assert.equal(vm.runInContext("server", main.context), undefined);
});

test("opening the Local Space waits for the old Computer to stop", async (t) => {
  const main = loadMain(t);
  let release;
  main.context.__stopGate = new Promise((resolve) => {
    release = resolve;
  });
  main.context.__opened = undefined;
  vm.runInContext(
    `
      localUrl = null;
      stopController = () => __stopGate;
      showSpace = async (key) => { __opened = key; };
    `,
    main.context,
  );
  const opening = vm.runInContext("openLocalSpace()", main.context);
  await flush();
  assert.equal(vm.runInContext("__opened", main.context), undefined);
  release();
  await opening;
  assert.equal(vm.runInContext("__opened", main.context), "local");
});

test("opening during a restart waits for the new origin", async (t) => {
  const main = loadMain(t);
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  main.context.__gate = gate;
  main.context.__resumed = [];
  vm.runInContext(
    `
      server = { pid: 1 };
      localUrl = "http://neha-old.localhost:7337/";
      localOrigin = "http://neha-old.localhost:7337";
      stopController = async () => {};
      stopSpace = async () => { await __gate; server = undefined; };
      startSpace = async () => {
        server = { pid: 2 };
        return { child: server, listening: "http://127.0.0.1:7443", setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-new.localhost:7443";
      resumeLocalComputer = () => __resumed.push(localOrigin);
    `,
    main.context,
  );
  const restarting = vm.runInContext("restartLocalSpace()", main.context);
  await flush();
  const opening = vm.runInContext("ensureLocalSpace()", main.context);
  await flush();
  assert.equal(await pending(opening), true, "the open waits for the restart");
  assert.deepEqual(
    JSON.parse(JSON.stringify(vm.runInContext("__resumed", main.context))),
    [],
    "the old origin is not resumed",
  );
  release();
  const [opened] = await Promise.all([opening, restarting]);
  assert.equal(opened, "http://neha-new.localhost:7443/");
  const resumed = JSON.parse(JSON.stringify(vm.runInContext("__resumed", main.context)));
  assert.ok(
    resumed.length > 0 && resumed.every((url) => url === "http://neha-new.localhost:7443"),
    "the new origin is the only one resumed",
  );
});

// ---------------------------------------------------------------- restarting ---

/** A page with the few members the window and restart code touch. */
function fakePage() {
  const page = new EventEmitter();
  page.destroyed = false;
  page.url = "";
  page.loads = [];
  page.sent = [];
  page.isDestroyed = () => page.destroyed;
  page.getURL = () => page.url;
  page.setWindowOpenHandler = () => {};
  page.loadURL = async (url) => {
    page.url = url;
    page.loads.push(url);
  };
  page.send = (...args) => page.sent.push(args);
  page.close = () => {
    page.destroyed = true;
  };
  return page;
}

function fakeView(page = fakePage()) {
  return { setBounds: () => {}, webContents: page };
}

/** The window the real `showSpace` needs in these tests. */
function installWindow(main) {
  const titles = [];
  main.context.__titles = titles;
  vm.runInContext(
    `
      mainWindow = {
        isDestroyed: () => false,
        isMinimized: () => false,
        show: () => {},
        focus: () => {},
        setTitle: (title) => __titles.push(title),
        contentView: { addChildView: () => {}, removeChildView: () => {} },
        getContentSize: () => [1200, 800],
      };
    `,
    main.context,
  );
  return titles;
}

test("an active restart recreates the view at the new origin and navigates there", async (t) => {
  const main = loadMain(t);
  installWindow(main);
  const events = [];
  const loads = [];
  const oldPage = fakePage();
  main.context.__events = events;
  main.context.__makePage = () => {
    const page = fakePage();
    page.loadURL = async (url) => {
      loads.push(url);
      page.url = url;
      page.loads.push(url);
    };
    return page;
  };
  main.context.__oldPage = oldPage;
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      server = { pid: 1 };
      model = selection.withLocal(selection.emptyModel(), { localComputer: false });
      model = selection.withRemoteAccess(model, ${JSON.stringify(enabled({ port: 7443 }))});
      stopSpace = async () => { __events.push("stop"); server = undefined; };
      startSpace = async () => {
        __events.push("start");
        server = { pid: 2 };
        return { child: server, listening: "http://127.0.0.1:7443", setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-abc.localhost:7443";
      removeView = () => __events.push("remove-old");
      createView = (url) => {
        __events.push(["create", url]);
        return { setBounds: () => {}, webContents: __makePage() };
      };
      spaces.set("local", {
        key: "local",
        url: "http://neha-abc.localhost:7337/",
        origin: "http://neha-abc.localhost:7337",
        online: true,
        waiting: 0,
        lastUsed: 0,
        view: { setBounds: () => {}, webContents: __oldPage },
      });
      activeKey = "local";
    `,
    main.context,
  );

  const restarted = await vm.runInContext("restartLocalSpace()", main.context);
  assert.equal(restarted, true);
  assert.equal(oldPage.destroyed, true, "the old view is disposed");
  assert.ok(events.includes("remove-old"));
  assert.ok(
    events.some(
      (event) =>
        Array.isArray(event) &&
        event[0] === "create" &&
        event[1] === "http://neha-abc.localhost:7443/",
    ),
    "the replacement view is created at the new origin",
  );
  assert.deepEqual(
    loads,
    ["http://neha-abc.localhost:7443/"],
    "the active view loads the new origin",
  );
  const entry = vm.runInContext('spaces.get("local")', main.context);
  assert.equal(entry.origin, "http://neha-abc.localhost:7443");
  assert.equal(entry.view.webContents.isDestroyed(), false);
  assert.notEqual(entry.view.webContents, oldPage, "the replacement view is a new one");
});

test("a hidden restart recreates the view so the next show uses the new origin", async (t) => {
  const main = loadMain(t);
  installWindow(main);
  const loads = [];
  const oldPage = fakePage();
  main.context.__loads = loads;
  main.context.__oldPage = oldPage;
  main.context.__makePage = () => {
    const page = fakePage();
    page.loadURL = async (url) => {
      loads.push(url);
      page.url = url;
    };
    return page;
  };
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled({ port: 7443 })),
  );
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      server = { pid: 1 };
      stopSpace = async () => { server = undefined; };
      startSpace = async () => {
        server = { pid: 2 };
        return { child: server, listening: "http://127.0.0.1:7443", setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-abc.localhost:7443";
      createView = (url) => ({ setBounds: () => {}, webContents: __makePage() });
      showMainWindow = () => {};
      spaces.set("local", {
        key: "local",
        url: "http://neha-abc.localhost:7337/",
        origin: "http://neha-abc.localhost:7337",
        online: true,
        waiting: 0,
        lastUsed: 0,
        view: { setBounds: () => {}, webContents: __oldPage },
      });
      activeKey = null;
    `,
    main.context,
  );

  await vm.runInContext("restartLocalSpace()", main.context);
  assert.equal(oldPage.destroyed, true);
  assert.deepEqual(loads, [], "a hidden Space is not loaded by the restart");
  const entry = vm.runInContext('spaces.get("local")', main.context);
  assert.equal(entry.origin, "http://neha-abc.localhost:7443");
  assert.equal(entry.online, false, "the next show reloads the new origin");

  // Returning through Connect phone loads the new origin on the first
  // navigation, never the old port the hidden view kept.
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.equal(loads.length, 1);
  assert.equal(loads[0], "http://neha-abc.localhost:7443/#connect-phone");
});

test("Connect phone leaves a fresh /setup URL and its token alone", async (t) => {
  const main = loadMain(t);
  installWindow(main);
  const loads = [];
  const created = [];
  main.context.__loads = loads;
  main.context.__created = created;
  main.context.__makePage = () => {
    const page = fakePage();
    page.loadURL = async (url) => {
      loads.push(url);
      page.url = url;
    };
    return page;
  };
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled({ port: 7337 })),
  );
  vm.runInContext(
    `
      spaces = new Map();
      server = {};
      localUrl = "http://neha-abc.localhost:7337/setup#secret";
      localOrigin = "http://neha-abc.localhost:7337";
      localListening = "http://127.0.0.1:7337";
      showMainWindow = () => {};
      createView = (url) => {
        __created.push(url);
        return { setBounds: () => {}, webContents: __makePage() };
      };
    `,
    main.context,
  );
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.deepEqual(created, ["http://neha-abc.localhost:7337/setup#secret"]);
  assert.deepEqual(loads, ["http://neha-abc.localhost:7337/setup#secret"]);
  assert.equal(
    loads[0].includes("connect-phone"),
    false,
    "setup keeps its one-time bootstrap token instead",
  );
});

test("changing Remote Access with the Local Space stopped only persists", async (t) => {
  const main = loadMain(t);
  const starts = 0;
  main.context.__starts = () => starts;
  vm.runInContext(
    `
      server = undefined;
      ensureLocalSpace = async () => { __starts(); return "http://neha-abc.localhost:7337/"; };
    `,
    main.context,
  );
  const restarted = await vm.runInContext("restartLocalSpace()", main.context);
  assert.equal(restarted, false);
  assert.equal(starts, 0);
  await flush();
});

test("an unexpected child exit clears the cached address and a re-save starts a process", async (t) => {
  const { child, main } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled()));
  vm.runInContext(
    `
      READY_GRACE_MS = 0;
      localUrl = "http://neha-abc.localhost:7337/";
      localOrigin = "http://neha-abc.localhost:7337";
      localListening = "http://127.0.0.1:7337";
      spaces.set("local", { key: "local", online: true, waiting: 0, lastUsed: 0 });
    `,
    main.context,
  );
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7337\n");
  await starting;
  assert.equal(vm.runInContext("server === undefined", main.context), false);

  // The Space dies on its own; its address no longer answers.
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(vm.runInContext("localUrl", main.context), null);
  assert.equal(vm.runInContext("localOrigin", main.context), null);
  assert.equal(vm.runInContext("localListening", main.context), undefined);
  assert.equal(vm.runInContext('spaces.get("local").online', main.context), false);

  // Re-saving the same enabled settings is a retry, not a no-op.
  let ensured = 0;
  main.context.__ensured = () => {
    ensured += 1;
  };
  vm.runInContext(
    `
      ensureLocalSpace = async () => {
        __ensured();
        server = { pid: 9 };
        localUrl = "http://neha-abc.localhost:7443/";
        localOrigin = "http://neha-abc.localhost:7443";
        localListening = "http://127.0.0.1:7443";
        return localUrl;
      };
    `,
    main.context,
  );
  main.context.__enabled = enabled();
  const result = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(ensured, 1);
  assert.equal(result.ok, true);
  assert.equal(result.view.running, true);
  assert.equal(result.view.localOrigin, "http://neha-abc.localhost:7443");
});

test("a restart waits for an in-flight start before taking ownership", async (t) => {
  const main = loadMain(t);
  const events = [];
  let starts = 0;
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  main.context.__events = events;
  main.context.__gate = () => gate;
  main.context.__next = () => {
    starts += 1;
    return starts;
  };
  vm.runInContext(
    `
      server = undefined;
      startSpace = async () => {
        const id = __next();
        __events.push(["spawn", id]);
        server = { id };
        if (id === 1) await __gate();
        return { child: server, listening: "http://127.0.0.1:" + (7300 + id), setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-abc.localhost:" + (7300 + server.id);
      stopSpace = async () => {
        __events.push(["stop", server.id]);
        server = undefined;
      };
    `,
    main.context,
  );

  const opening = vm.runInContext("ensureLocalSpace()", main.context);
  await flush();
  const restarting = vm.runInContext("restartLocalSpace()", main.context);
  await flush();
  assert.deepEqual(JSON.parse(JSON.stringify(events)), [["spawn", 1]], "the start is not killed");
  release();
  const [url, restarted] = await Promise.all([opening, restarting]);
  assert.equal(url, "http://neha-abc.localhost:7301/");
  assert.equal(restarted, true);
  assert.deepEqual(JSON.parse(JSON.stringify(events)), [
    ["spawn", 1],
    ["stop", 1],
    ["spawn", 2],
  ]);
  assert.equal(vm.runInContext("server.id", main.context), 2);
});

test("a failed rebind on the new port is reconciled by the next successful start", async (t) => {
  const main = loadMain(t);
  installWindow(main);
  const loads = [];
  const created = [];
  const oldPage = fakePage();
  main.context.__loads = loads;
  main.context.__created = created;
  main.context.__oldPage = oldPage;
  main.context.__makePage = () => {
    const page = fakePage();
    page.loadURL = async (url) => {
      loads.push(url);
      page.url = url;
      page.loads.push(url);
    };
    return page;
  };
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled({ port: 7443 })),
  );
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      activeKey = null;
      server = { pid: 1 };
      localUrl = "http://neha-abc.localhost:7337/";
      localOrigin = "http://neha-abc.localhost:7337";
      localListening = "http://127.0.0.1:7337";
      showMainWindow = () => {};
      stopSpace = async () => { server = undefined; };
      let attempts = 0;
      startSpace = async () => {
        attempts += 1;
        if (attempts === 1) {
          const error = new Error("bind failed");
          error.portConflict = true;
          throw error;
        }
        server = { pid: 2 };
        return { child: server, listening: "http://127.0.0.1:7443", setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-abc.localhost:7443";
      createView = (url) => {
        __created.push(url);
        return { setBounds: () => {}, webContents: __makePage() };
      };
      spaces.set("local", {
        key: "local",
        url: localUrl,
        origin: localOrigin,
        online: true,
        waiting: 0,
        lastUsed: 0,
        view: { setBounds: () => {}, webContents: __oldPage },
      });
    `,
    main.context,
  );

  // The running Space on A cannot rebind on B.
  const failed = await vm.runInContext("restartLocalSpace()", main.context).then(
    () => null,
    (error) => error,
  );
  assert.ok(failed, "the restart fails on the taken port");
  assert.equal(vm.runInContext("localUrl", main.context), null);
  assert.equal(
    vm.runInContext('spaces.get("local").origin', main.context),
    "http://neha-abc.localhost:7337",
    "the entry still names A until a start succeeds",
  );

  // Try again starts the child directly, with no restart to reconcile it.
  await vm.runInContext("ensureLocalSpace()", main.context);
  assert.equal(vm.runInContext("localUrl", main.context), "http://neha-abc.localhost:7443/");
  const entry = vm.runInContext('spaces.get("local")', main.context);
  assert.equal(entry.url, "http://neha-abc.localhost:7443/");
  assert.equal(entry.origin, "http://neha-abc.localhost:7443");
  assert.equal(entry.online, false, "the next show reloads the reconciled view");
  assert.deepEqual(created, ["http://neha-abc.localhost:7443/"]);
  assert.equal(oldPage.destroyed, true);

  // Connect phone then loads B, never the retained A.
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.equal(loads.at(-1), "http://neha-abc.localhost:7443/#connect-phone");
  assert.equal(
    loads.some((url) => url.includes(":7337")),
    false,
  );
});

test("a failed start releases the sleep blocker", async (t) => {
  const calls = [];
  const powerSaveBlocker = {
    start(type) {
      calls.push(["start", type]);
      return 5;
    },
    isStarted(id) {
      return id === 5;
    },
    stop(id) {
      calls.push(["stop", id]);
    },
  };
  const { child, main } = spawningShell(t, { powerSaveBlocker });
  setModel(main, withRemoteAccess(emptyModel(), enabled()));
  vm.runInContext("server = {}; updateSleepPrevention();", main.context);
  assert.deepEqual(calls, [["start", "prevent-app-suspension"]]);

  const starting = vm.runInContext("startSpace()", main.context);
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await starting.catch(() => {});
  assert.deepEqual(calls.at(-1), ["stop", 5], "the blocker does not outlive the failed child");
  assert.equal(vm.runInContext("sleepBlocker.active()", main.context), false);
});

test("a restart racing quit leaves no child behind and no later start", async (t) => {
  const main = loadMain(t);
  const calls = [];
  let releaseStop;
  const stopGate = new Promise((resolve) => {
    releaseStop = resolve;
  });
  main.context.__calls = calls;
  main.context.__gate = () => stopGate;
  vm.runInContext(
    `
      computerControllers = new Map();
      quitting = false;
      server = { pid: 1 };
      startSpace = async () => { __calls.push("start"); return { child: {}, listening: "http://127.0.0.1:7443", setup: null, browser: null }; };
      discoverOrigin = async () => "http://neha-abc.localhost:7443";
      stopSpace = async () => { __calls.push("stop"); await __gate(); server = undefined; };
    `,
    main.context,
  );

  const restarting = vm.runInContext("restartLocalSpace()", main.context);
  await flush();
  assert.equal(calls.includes("stop"), true, "the restart reached its stop");

  vm.runInContext("quitting = true", main.context);
  let cleaned = false;
  const cleaning = vm.runInContext("cleanup()", main.context).then(() => {
    cleaned = true;
  });
  await flush();
  assert.equal(cleaned, false, "cleanup waits for the in-flight restart");
  assert.equal(calls.includes("start"), false, "no child starts after quit");

  releaseStop();
  await Promise.all([restarting, cleaning]);
  assert.equal(calls.includes("start"), false, "the aborted restart never spawned");
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(vm.runInContext("hasLocalServices()", main.context), false);
  assert.equal(vm.runInContext("localSpaceNeedsStart", main.context), false);

  // A start attempted after quit is refused instead of spawning behind cleanup.
  const before = calls.filter((call) => call === "start").length;
  await assert.rejects(vm.runInContext("ensureLocalSpace()", main.context), /quitting/);
  assert.equal(calls.filter((call) => call === "start").length, before);
});

test("a replaced child's late relay line cannot overwrite the new relay state", async (t) => {
  const { child, main } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  vm.runInContext("READY_GRACE_MS = 0;", main.context);
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://old.relay.example.com\n");
  await flush();
  const view = () =>
    JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view().relayOrigin, "https://old.relay.example.com");

  // The child has exited (stdout may still drain) and a replacement child is
  // already connecting; the old child's trailing line must not win.
  child.exitCode = 1;
  child.emit("exit", 1, null);
  vm.runInContext("server = { pid: 2 }; relayReporter.connecting();", main.context);
  child.stdout.write("Relay status: connected https://stale.relay.example.com\n");
  await flush();
  const current = view();
  assert.equal(current.relayStatus, "connecting");
  assert.equal(current.relayOrigin, null);
  assert.equal(current.relayLatencyMs, null);

  child.emit("close", 1, null);
  await flush();
  assert.equal(view().relayStatus, "connecting", "the old close cannot reset the replacement");
});

test("a failed relay health probe reports its reason class and broadcasts it", async (t) => {
  let releaseProbe;
  const gate = new Promise((resolve) => {
    releaseProbe = resolve;
  });
  const fetch = async () => {
    await gate;
    return new Response("not this Space", { status: 404 });
  };
  const { child, main } = spawningShell(t, { fetch });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  const launcherSent = [];
  main.context.__launcherSent = launcherSent;
  vm.runInContext(
    `
      READY_GRACE_MS = 0;
      launcherView = {
        webContents: {
          isDestroyed: () => false,
          send: (...args) => __launcherSent.push(args),
        },
      };
    `,
    main.context,
  );
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  const view = () =>
    JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view().relayProbeStatus, "probing");
  assert.equal(view().relayProbeReason, null);

  releaseProbe();
  await flush();
  await flush();
  const failed = view();
  assert.equal(failed.relayStatus, "connected");
  assert.equal(failed.relayProbeStatus, "failed");
  assert.equal(failed.relayProbeReason, "host");
  assert.equal(failed.relayLatencyMs, null);
  assert.equal(launcherSent.at(-1)[0], CHANNELS.remoteAccessChanged);
  assert.equal(launcherSent.at(-1)[1].relayProbeStatus, "failed");
  assert.equal(launcherSent.at(-1)[1].relayProbeReason, "host");
  assert.equal(
    main.logLines.some((line) => /relay health probe failed: host/.test(line)),
    true,
  );

  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
});

test("a probe failure for an invalid origin folds into unreachable", async (t) => {
  const { child, main } = spawningShell(t, {
    fetch: async () => new Response("ok", { status: 200 }),
  });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  vm.runInContext("READY_GRACE_MS = 0;", main.context);
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected not-a-valid-origin\n");
  await flush();
  await flush();
  const view = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view.relayStatus, "connected");
  assert.equal(view.relayProbeStatus, "failed");
  assert.equal(view.relayProbeReason, "unreachable");
  assert.equal(
    main.logLines.some((line) => /relay health probe failed: unreachable/.test(line)),
    true,
  );
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
});

test("a stale probe failure landing after disconnect is dropped", async (t) => {
  let releaseProbe;
  const gate = new Promise((resolve) => {
    releaseProbe = resolve;
  });
  const fetch = async () => {
    await gate;
    throw Object.assign(new Error("connect failed"), { code: "ETIMEDOUT" });
  };
  const { child, main } = spawningShell(t, { fetch });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  vm.runInContext("READY_GRACE_MS = 0;", main.context);
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  child.stdout.write("Relay status: disconnected\n");
  await flush();
  releaseProbe();
  await flush();
  await flush();
  const view = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view.relayStatus, "disconnected");
  assert.equal(view.relayProbeStatus, null);
  assert.equal(view.relayProbeReason, null);
  assert.equal(view.relayLatencyMs, null);
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
});

test("a non-relay Space's relay status line never moves relay state", async (t) => {
  const { child, main } = spawningShell(t, {
    fetch: async () => new Response("ok", { status: 200 }),
  });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled()));
  const launcherSent = [];
  main.context.__launcherSent = launcherSent;
  vm.runInContext(
    `
      READY_GRACE_MS = 0;
      launcherView = {
        webContents: {
          isDestroyed: () => false,
          send: (...args) => __launcherSent.push(args),
        },
      };
    `,
    main.context,
  );
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  assert.equal(launcherSent.length, 0, "a proxy child's relay line is ignored");

  // Even if the saved mode later changes while this child keeps running, no
  // relay state was recorded behind its back.
  vm.runInContext(
    `model = selection.withRemoteAccess(model, ${JSON.stringify(relay())});`,
    main.context,
  );
  const view = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view.mode, "relay");
  assert.equal(view.relayStatus, null);
  assert.equal(view.relayProbeStatus, null);
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
});

test("stopping a relay child clears ctx.server before resetting relay state", async (t) => {
  const fetch = () => new Promise(() => {});
  const { child, main } = spawningShell(t, { fetch });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  const launcherSent = [];
  main.context.__launcherSent = launcherSent;
  vm.runInContext(
    `
      READY_GRACE_MS = 0;
      launcherView = {
        webContents: {
          isDestroyed: () => false,
          send: (...args) => __launcherSent.push(args),
        },
      };
    `,
    main.context,
  );
  const starting = vm.runInContext("startSpace()", main.context);
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  const view = () =>
    JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view().relayStatus, "connected");

  // Hold the child open while the stop is in flight: clearing the relay state
  // before ctx.server would report a running Space with no relay status.
  child.kill = () => {
    child.killed = true;
  };
  const stopping = vm.runInContext("stopSpace()", main.context);
  await flush();
  assert.equal(vm.runInContext("Boolean(server)", main.context), true);
  assert.equal(view().running, true);
  assert.equal(view().relayStatus, "connected");
  assert.equal(view().relayProbeStatus, "probing");
  assert.equal(
    launcherSent.some(([, pushed]) => pushed.running === true && pushed.relayStatus === null),
    false,
    "no pending flash while the child is still closing",
  );

  child.exitCode = 0;
  child.emit("exit", 0, null);
  child.emit("close", 0, null);
  await stopping;
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(view().running, false);
  assert.equal(view().relayStatus, null);
  assert.equal(view().relayProbeStatus, null);
  assert.equal(view().relayProbeReason, null);
  assert.equal(launcherSent.at(-1)[1].running, false);
});
