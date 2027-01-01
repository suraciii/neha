// The Local Space start plan, its failure classification, and the Remote
// Access restart rule.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const { portConflict, spaceLaunch } = require("../src/local-space");
const {
  emptyModel,
  emptyRemoteAccess,
  validateRemoteAccess,
  withLocal,
  withRemoteAccess,
} = require("../src/selection");
const {
  createFakePage,
  createFakeSpaceChild,
  createFakeWindow,
  createTestShell,
  fakePid,
  flush,
} = require("./support/shell-harness");

// Synthetic Space pids used by the fake children below. The harness keeps a
// kill aimed at these numbers from reaching a real process on the runner.
for (const pid of [1, 2, 9]) fakePid(pid);

// These tests own the Local Space child, not its Computer watcher. Opening the
// Space now always resumes this computer; stub the watcher so its login poll
// does not keep the test process alive.
function createLocalSpaceShell(t, options) {
  const main = createTestShell(t, options);
  main.ctx.resumeLocalComputer = () => {};
  return main;
}

const ENABLED_ORIGIN = "https://my-pc.tailnet.ts.net";
const RELAY_ORIGIN = "https://relay.example.com";

function setModel(main, model) {
  main.ctx.model = model;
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
  assert.deepEqual(launch.args, ["serve", "--port", "7337", "--ui", "/ui", "--direct"]);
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
    "--direct",
  ]);
  assert.deepEqual(launch.env, {});
  // A disabled record ignores relay fields and needs no token file.
  assert.deepEqual(spaceLaunch({ ...relay(), enabled: false }, "/ui"), {
    args: ["serve", "--port", "0", "--ui", "/ui", "--direct"],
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
  assert.deepEqual(spaceLaunch(legacy, "/ui").args, [
    "serve",
    "--port",
    "7443",
    "--ui",
    "/ui",
    "--direct",
  ]);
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
      args: ["serve", "--port", "0", "--ui", "/ui", "--direct"],
      env: {},
    });
  }
});

test("Direct access is on by default and a saved relay origin is passed as an origin", () => {
  // A record from a shell that predates Direct access keeps it on.
  const legacy = { enabled: false, mode: "relay", port: 7337 };
  assert.deepEqual(spaceLaunch(legacy, "/ui").args, [
    "serve",
    "--port",
    "0",
    "--ui",
    "/ui",
    "--direct",
  ]);
  assert.deepEqual(spaceLaunch({ ...emptyRemoteAccess(), direct: false }, "/ui").args, [
    "serve",
    "--port",
    "0",
    "--ui",
    "/ui",
  ]);
  // The direct relay origin is an https origin, even over loopback.
  assert.deepEqual(
    spaceLaunch({ ...emptyRemoteAccess(), directRelayUrl: "https://relay.example.com/" }, "/ui")
      .args,
    [
      "serve",
      "--port",
      "0",
      "--ui",
      "/ui",
      "--direct",
      "--direct-relay",
      "https://relay.example.com",
    ],
  );
  // A disabled Direct switch never passes its saved relay address.
  assert.deepEqual(
    spaceLaunch(
      { ...emptyRemoteAccess(), direct: false, directRelayUrl: "https://relay.example.com" },
      "/ui",
    ).args,
    ["serve", "--port", "0", "--ui", "/ui"],
  );
});

test("A direct relay fingerprint rides the launch only beside its relay address", () => {
  const FINGERPRINT = "ab".repeat(32);
  const pin = { directRelayUrl: "https://relay.example.com", directCaSha256: FINGERPRINT };
  const pinned = { ...emptyRemoteAccess(), ...pin };
  const pinnedRelay = { ...relay(), ...pin };
  const pinnedProxy = { ...enabled(), ...pin };
  // The fingerprint is public data, so it travels on the command line after
  // the relay it pins, in every Remote Access mode.
  assert.deepEqual(spaceLaunch(pinned, "/ui").args, [
    "serve",
    "--port",
    "0",
    "--ui",
    "/ui",
    "--direct",
    "--direct-relay",
    "https://relay.example.com",
    "--direct-ca-sha256",
    FINGERPRINT,
  ]);
  assert.deepEqual(spaceLaunch(pinnedRelay, "/ui", "/data/relay-token").args, [
    "serve",
    "--port",
    "0",
    "--ui",
    "/ui",
    "--relay",
    RELAY_ORIGIN,
    "--relay-token-file",
    "/data/relay-token",
    "--direct",
    "--direct-relay",
    "https://relay.example.com",
    "--direct-ca-sha256",
    FINGERPRINT,
  ]);
  const proxy = spaceLaunch(pinnedProxy, "/ui");
  assert.deepEqual(proxy.args.slice(-5), [
    "--direct",
    "--direct-relay",
    "https://relay.example.com",
    "--direct-ca-sha256",
    FINGERPRINT,
  ]);
  // The relay token stays in its file: the only token argument names the file,
  // and no argument or variable carries a secret.
  const relayLaunch = spaceLaunch(pinnedRelay, "/ui", "/data/relay-token");
  assert.deepEqual(
    relayLaunch.args.filter((arg) => arg.startsWith("--") && /token/i.test(arg)),
    ["--relay-token-file"],
  );
  for (const launch of [spaceLaunch(pinned, "/ui"), spaceLaunch(pinnedProxy, "/ui"), relayLaunch]) {
    assert.equal(
      launch.args.some((arg) => /neha-grant|invite-token/.test(arg)),
      false,
    );
    assert.equal(
      Object.keys(launch.env).some((name) => /token|secret/i.test(name)),
      false,
    );
  }
  assert.deepEqual(spaceLaunch(pinned, "/ui").env, {});
  assert.deepEqual(relayLaunch.env, {});
  // Without a relay address there is nothing to pin: the fingerprint is not
  // passed, and the Space is not refused over it.
  for (const remoteAccess of [
    { ...emptyRemoteAccess(), directCaSha256: FINGERPRINT },
    { ...emptyRemoteAccess(), directCaSha256: "not-a-fingerprint" },
  ]) {
    assert.deepEqual(spaceLaunch(remoteAccess, "/ui").args, [
      "serve",
      "--port",
      "0",
      "--ui",
      "/ui",
      "--direct",
    ]);
  }
  // A disabled Direct switch passes neither the relay nor its fingerprint.
  assert.deepEqual(spaceLaunch({ ...pinned, direct: false }, "/ui").args, [
    "serve",
    "--port",
    "0",
    "--ui",
    "/ui",
  ]);
  // A saved record reaches the launch normalized; a raw unusable fingerprint
  // beside a relay is refused rather than pinned silently.
  assert.throws(
    () => spaceLaunch({ ...pinned, directCaSha256: "not-a-fingerprint" }, "/ui"),
    /64 hexadecimal/,
  );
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

/** Loads the shell with one fake Space child and records its spawn. */
function spawningShell(t, options = {}) {
  const child = createFakeSpaceChild();
  const spawns = [];
  const main = createLocalSpaceShell(t, {
    ...options,
    childProcess: {
      spawn: (command, args, spawnOptions) => {
        spawns.push({ command, args, options: spawnOptions });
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
  main.ctx.showRemoteAccessSettings = () => {
    settingsOpened += 1;
  };
  main.setDialogResponse(1);
  const starting = main.ctx.startSpace();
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
  const starting = main.ctx.startSpace();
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
  const starting = main.ctx.startSpace();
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

test("a structured store refusal records the recovery state", async (t) => {
  const { child, main } = spawningShell(t);
  const spaceId = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
  const starting = main.ctx.startSpace();
  const outcome = starting.then(
    () => null,
    (error) => error,
  );
  child.stderr.write(
    `{"level":"error","message":"starting"}\nNEHA_STARTUP_ERROR {"code":"space_store_refused","space_id":"${spaceId}","reason":"previous projection rebuild did not finish"}\n`,
  );
  child.exitCode = 3;
  child.emit("exit", 3, null);
  child.emit("close", 3, null);
  const error = await outcome;
  assert.equal(error.spaceRefused, true);
  assert.deepEqual(main.ctx.localSpaceRecovery, {
    spaceRefused: true,
    spaceId,
    reason: "previous projection rebuild did not finish",
  });
  assert.equal(main.ctx.server, undefined);
});

test("exit status 3 without the diagnostic line is an ordinary start failure", async (t) => {
  const { child, main } = spawningShell(t);
  const starting = main.ctx.startSpace();
  const outcome = starting.then(
    () => null,
    (error) => error,
  );
  child.exitCode = 3;
  child.emit("exit", 3, null);
  child.emit("close", 3, null);
  const error = await outcome;
  assert.equal(error.spaceRefused, undefined);
  assert.equal(main.ctx.localSpaceRecovery, null);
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
    NEHA_DIRECT_RELAY: "https://stale-direct-relay.example.com",
    NEHA_DIRECT_RELAY_TOKEN: "stale-direct-relay-token",
  };
  Object.assign(main.process.env, inherited);
  const starting = main.ctx.startSpace();
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await starting.catch(() => {});
  assert.deepEqual(spawns[0].args.slice(1, 5), ["serve", "--port", "0", "--ui"]);
  for (const name of Object.keys(inherited)) {
    assert.equal(spawns[0].options.env[name], undefined, name);
  }
  assert.deepEqual(
    main.ctx.remoteAccessStatus(),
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
  Object.assign(main.process.env, {
    NEHA_PUBLIC_URL: "https://stale.example",
    NEHA_TRUSTED_PROXIES: "10.0.0.1",
    NEHA_RELAY_URL: "https://stale-relay.example.com",
    NEHA_RELAY_TOKEN: "stale-relay-token",
  });
  const starting = main.ctx.startSpace();
  assert.equal(spawns.length, 1);
  assert.deepEqual(spawns[0].args.slice(1, 5), ["serve", "--port", "0", "--ui"]);
  assert.equal(
    spawns[0].args[5],
    main.ctx.uiDir(),
    "the client build directory stays one argument",
  );
  assert.deepEqual(spawns[0].args.slice(6), [
    "--relay",
    RELAY_ORIGIN,
    "--relay-token-file",
    path.join(main.home, "space", "host", "relay-token"),
    "--direct",
  ]);
  for (const name of [
    "NEHA_PUBLIC_URL",
    "NEHA_TRUSTED_PROXIES",
    "NEHA_RELAY_URL",
    "NEHA_RELAY_TOKEN",
  ]) {
    assert.equal(spawns[0].options.env[name], undefined, name);
  }
  const computer = main.ctx.computerEnv();
  assert.equal(computer.NEHA_RELAY_URL, undefined, "the daemon does not inherit the relay URL");
  assert.equal(computer.NEHA_RELAY_TOKEN, undefined, "the daemon does not inherit the relay token");
  const view = main.ctx.remoteAccessView();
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

test("a relay start without a saved token fails clearly instead of using a missing file", async (t) => {
  const { main, spawns } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  const error = await main.ctx.startSpace().then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.match(error.message, /invite token/i);
  assert.equal(spawns.length, 0, "no relay child starts without a token file");
  assert.equal(main.ctx.server, undefined);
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
  main.ctx.READY_GRACE_MS = 0;
  main.ctx.launcherView = {
    webContents: {
      isDestroyed: () => false,
      send: (...args) => launcherSent.push(args),
    },
  };
  const starting = main.ctx.startSpace();
  const view = () => main.ctx.remoteAccessView();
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
  main.ctx.server = {};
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
  main.ctx.READY_GRACE_MS = 0;
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;

  const view = () => main.ctx.remoteAccessView();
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
  const starting = main.ctx.startSpace();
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
  const main = createLocalSpaceShell(t);
  let starts = 0;
  main.ctx.startSpace = async () => {
    starts += 1;
    const pid = starts;
    await new Promise((resolve) => setImmediate(resolve));
    return { child: { pid }, listening: "http://127.0.0.1:7337", setup: null, browser: null };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7337";

  const [first, second] = await Promise.all([
    main.ctx.ensureLocalSpace(),
    main.ctx.ensureLocalSpace(),
  ]);
  assert.equal(starts, 1, "the second caller joins the first start");
  assert.equal(first, "http://neha-abc.localhost:7337/");
  assert.equal(second, first);
});

test("a Local Space launch pipes stdin for the desktop EOF stop", async (t) => {
  const { child, main, spawns } = spawningShell(t);
  main.ctx.READY_GRACE_MS = 0;
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7337\n");
  const started = await starting;
  assert.equal(started.child, child);
  assert.deepEqual(spawns[0].options.stdio, ["pipe", "pipe", "pipe"]);
  assert.equal(spawns[0].options.env.NEHA_DESKTOP_STOP_ON_EOF, "1");
  assert.doesNotThrow(
    () => child.stdin.emit("error", new Error("EPIPE")),
    "a late stdin EPIPE is swallowed instead of becoming uncaught",
  );
  child.exitCode = 0;
  child.emit("close", 0, null);
  await flush();
});

test("a successful start clears an earlier refusal state", async (t) => {
  const main = createLocalSpaceShell(t);
  main.ctx.localSpaceRecovery = {
    spaceRefused: true,
    spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    reason: "previous projection rebuild did not finish",
  };
  main.ctx.startSpace = async () => ({
    child: { pid: 7337 },
    listening: "http://127.0.0.1:7337",
    setup: null,
    browser: null,
  });
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7337";
  await main.ctx.ensureLocalSpace();
  assert.equal(main.ctx.localSpaceRecovery, null);
});

test("opening the Local Space waits for a recovery in progress", async (t) => {
  const main = createLocalSpaceShell(t);
  let starts = 0;
  main.ctx.startSpace = async () => {
    starts += 1;
    return { child: { pid: 7338 }, listening: "http://127.0.0.1:7338", setup: null, browser: null };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7338";
  let release;
  const barrier = new Promise((resolve) => {
    release = resolve;
  });
  main.ctx.localSpaceRestoreTask = barrier;
  const opening = main.ctx.ensureLocalSpace();
  await flush();
  assert.equal(starts, 0, "no child starts while recovery owns the database");
  main.ctx.localSpaceRestoreTask = null;
  release();
  await opening;
  assert.equal(starts, 1);
});

test("a Space start without a listening address closes its child and fails clearly", async (t) => {
  const main = createLocalSpaceShell(t);
  const child = createFakeSpaceChild();
  let kills = 0;
  main.ctx.startSpace = async () => {
    main.ctx.server = child;
    return { child, listening: undefined, setup: undefined, browser: undefined };
  };
  // Stop the child through its own kill hook so the close path stays
  // platform-independent: on Windows the shell otherwise shells out to
  // taskkill, which the harness turns into a no-op for a synthetic pid.
  main.ctx.killTree = (target) => {
    kills += 1;
    target.kill();
  };

  const error = await main.ctx.ensureLocalSpace().then(
    () => {
      throw new Error("the start should have failed");
    },
    (reason) => reason,
  );
  assert.match(error.message, /listening address/);
  assert.equal(kills, 1, "the child is closed through the shell's kill path");
  assert.equal(child.killed, true, "the child that never printed an address is closed");
  assert.equal(main.ctx.server, undefined);
});

test("opening the Local Space waits for the old Computer to stop", async (t) => {
  const main = createLocalSpaceShell(t);
  let release;
  const stopGate = new Promise((resolve) => {
    release = resolve;
  });
  let opened;
  main.ctx.localUrl = null;
  main.ctx.stopController = () => stopGate;
  main.ctx.showSpace = async (key) => {
    opened = key;
  };

  const opening = main.ctx.openLocalSpace();
  await flush();
  assert.equal(opened, undefined);
  release();
  await opening;
  assert.equal(opened, "local");
});

test("opening during a restart waits for the new origin", async (t) => {
  const main = createLocalSpaceShell(t);
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const resumed = [];
  main.ctx.server = { pid: 1 };
  main.ctx.localUrl = "http://neha-old.localhost:7337/";
  main.ctx.localOrigin = "http://neha-old.localhost:7337";
  main.ctx.stopController = async () => {};
  main.ctx.stopSpace = async () => {
    await gate;
    main.ctx.server = undefined;
  };
  main.ctx.startSpace = async () => {
    main.ctx.server = { pid: 2 };
    return {
      child: main.ctx.server,
      listening: "http://127.0.0.1:7443",
      setup: null,
      browser: null,
    };
  };
  main.ctx.discoverOrigin = async () => "http://neha-new.localhost:7443";
  main.ctx.resumeLocalComputer = () => resumed.push(main.ctx.localOrigin);

  const restarting = main.ctx.restartLocalSpace();
  await flush();
  const opening = main.ctx.ensureLocalSpace();
  await flush();
  assert.equal(await pending(opening), true, "the open waits for the restart");
  assert.deepEqual(resumed, [], "the old origin is not resumed");
  release();
  const [opened] = await Promise.all([opening, restarting]);
  assert.equal(opened, "http://neha-new.localhost:7443/");
  assert.ok(
    resumed.length > 0 && resumed.every((url) => url === "http://neha-new.localhost:7443"),
    "the new origin is the only one resumed",
  );
});

// ---------------------------------------------------------------- restarting ---

/** The window the real `showSpace` needs in these tests. */
function installWindow(main) {
  const win = createFakeWindow();
  main.ctx.mainWindow = win;
  return win.titles;
}

test("an active restart recreates the view at the new origin and navigates there", async (t) => {
  const main = createLocalSpaceShell(t);
  installWindow(main);
  const events = [];
  const loads = [];
  const oldPage = createFakePage();
  const makePage = () => createFakePage({ loads });
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.server = { pid: 1 };
  main.ctx.model = withRemoteAccess(
    withLocal(emptyModel(), { localComputer: false }),
    enabled({ port: 7443 }),
  );
  main.ctx.stopSpace = async () => {
    events.push("stop");
    main.ctx.server = undefined;
  };
  main.ctx.startSpace = async () => {
    events.push("start");
    main.ctx.server = { pid: 2 };
    return {
      child: main.ctx.server,
      listening: "http://127.0.0.1:7443",
      setup: null,
      browser: null,
    };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7443";
  main.ctx.removeView = () => events.push("remove-old");
  main.ctx.createView = (url) => {
    events.push(["create", url]);
    return { setBounds: () => {}, webContents: makePage() };
  };
  main.ctx.spaces.set("local", {
    key: "local",
    url: "http://neha-abc.localhost:7337/",
    origin: "http://neha-abc.localhost:7337",
    online: true,
    waiting: 0,
    lastUsed: 0,
    view: { setBounds: () => {}, webContents: oldPage },
  });
  main.ctx.activeKey = "local";

  const restarted = await main.ctx.restartLocalSpace();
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
  const entry = main.ctx.spaces.get("local");
  assert.equal(entry.origin, "http://neha-abc.localhost:7443");
  assert.equal(entry.view.webContents.isDestroyed(), false);
  assert.notEqual(entry.view.webContents, oldPage, "the replacement view is a new one");
});

test("a hidden restart recreates the view so the next show uses the new origin", async (t) => {
  const main = createLocalSpaceShell(t);
  installWindow(main);
  const loads = [];
  const oldPage = createFakePage();
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled({ port: 7443 })),
  );
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.server = { pid: 1 };
  main.ctx.stopSpace = async () => {
    main.ctx.server = undefined;
  };
  main.ctx.startSpace = async () => {
    main.ctx.server = { pid: 2 };
    return {
      child: main.ctx.server,
      listening: "http://127.0.0.1:7443",
      setup: null,
      browser: null,
    };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7443";
  main.ctx.createView = () => ({ setBounds: () => {}, webContents: createFakePage({ loads }) });
  main.ctx.showMainWindow = () => {};
  main.ctx.spaces.set("local", {
    key: "local",
    url: "http://neha-abc.localhost:7337/",
    origin: "http://neha-abc.localhost:7337",
    online: true,
    waiting: 0,
    lastUsed: 0,
    view: { setBounds: () => {}, webContents: oldPage },
  });
  main.ctx.activeKey = null;

  await main.ctx.restartLocalSpace();
  assert.equal(oldPage.destroyed, true);
  assert.deepEqual(loads, [], "a hidden Space is not loaded by the restart");
  const entry = main.ctx.spaces.get("local");
  assert.equal(entry.origin, "http://neha-abc.localhost:7443");
  assert.equal(entry.online, false, "the next show reloads the new origin");

  // Returning through Connect phone loads the new origin on the first
  // navigation, never the old port the hidden view kept.
  await main.ctx.connectPhoneFromMenu();
  assert.equal(loads.length, 1);
  assert.equal(loads[0], "http://neha-abc.localhost:7443/#connect-phone");
});

test("Connect phone leaves a fresh /setup URL and its token alone", async (t) => {
  const main = createLocalSpaceShell(t);
  installWindow(main);
  const loads = [];
  const created = [];
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled({ port: 7337 })),
  );
  main.ctx.spaces = new Map();
  main.ctx.server = {};
  main.ctx.localUrl = "http://neha-abc.localhost:7337/setup#secret";
  main.ctx.localOrigin = "http://neha-abc.localhost:7337";
  main.ctx.localListening = "http://127.0.0.1:7337";
  main.ctx.showMainWindow = () => {};
  main.ctx.createView = (url) => {
    created.push(url);
    return { setBounds: () => {}, webContents: createFakePage({ loads }) };
  };

  await main.ctx.connectPhoneFromMenu();
  assert.deepEqual(created, ["http://neha-abc.localhost:7337/setup#secret"]);
  assert.deepEqual(loads, ["http://neha-abc.localhost:7337/setup#secret"]);
  assert.equal(
    loads[0].includes("connect-phone"),
    false,
    "setup keeps its one-time bootstrap token instead",
  );
});

test("changing Remote Access with the Local Space stopped only persists", async (t) => {
  const main = createLocalSpaceShell(t);
  let starts = 0;
  main.ctx.server = undefined;
  main.ctx.ensureLocalSpace = async () => {
    starts += 1;
    return "http://neha-abc.localhost:7337/";
  };
  const restarted = await main.ctx.restartLocalSpace();
  assert.equal(restarted, false);
  assert.equal(starts, 0);
  await flush();
});

test("an unexpected child exit clears the cached address and a re-save starts a process", async (t) => {
  const { child, main } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled()));
  main.ctx.READY_GRACE_MS = 0;
  main.ctx.localUrl = "http://neha-abc.localhost:7337/";
  main.ctx.localOrigin = "http://neha-abc.localhost:7337";
  main.ctx.localListening = "http://127.0.0.1:7337";
  main.ctx.spaces.set("local", { key: "local", online: true, waiting: 0, lastUsed: 0 });

  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7337\n");
  await starting;
  assert.equal(main.ctx.server === undefined, false);

  // The Space dies on its own; its address no longer answers.
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await flush();
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.localUrl, null);
  assert.equal(main.ctx.localOrigin, null);
  assert.equal(main.ctx.localListening, undefined);
  assert.equal(main.ctx.spaces.get("local").online, false);

  // Re-saving the same enabled settings is a retry, not a no-op.
  let ensured = 0;
  main.ctx.ensureLocalSpace = async () => {
    ensured += 1;
    main.ctx.server = { pid: 9 };
    main.ctx.localUrl = "http://neha-abc.localhost:7443/";
    main.ctx.localOrigin = "http://neha-abc.localhost:7443";
    main.ctx.localListening = "http://127.0.0.1:7443";
    return main.ctx.localUrl;
  };
  const result = await main.ctx.setRemoteAccess(enabled());
  assert.equal(ensured, 1);
  assert.equal(result.ok, true);
  assert.equal(result.view.running, true);
  assert.equal(result.view.localOrigin, "http://neha-abc.localhost:7443");
});

test("a restart waits for an in-flight start before taking ownership", async (t) => {
  const main = createLocalSpaceShell(t);
  const events = [];
  let starts = 0;
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  main.ctx.server = undefined;
  main.ctx.startSpace = async () => {
    starts += 1;
    const id = starts;
    events.push(["spawn", id]);
    main.ctx.server = { id };
    if (id === 1) await gate;
    return {
      child: main.ctx.server,
      listening: `http://127.0.0.1:${7300 + id}`,
      setup: null,
      browser: null,
    };
  };
  main.ctx.discoverOrigin = async () => `http://neha-abc.localhost:${7300 + main.ctx.server.id}`;
  main.ctx.stopSpace = async () => {
    events.push(["stop", main.ctx.server.id]);
    main.ctx.server = undefined;
  };

  const opening = main.ctx.ensureLocalSpace();
  await flush();
  const restarting = main.ctx.restartLocalSpace();
  await flush();
  assert.deepEqual(events, [["spawn", 1]], "the start is not killed");
  release();
  const [url, restarted] = await Promise.all([opening, restarting]);
  assert.equal(url, "http://neha-abc.localhost:7301/");
  assert.equal(restarted, true);
  assert.deepEqual(events, [
    ["spawn", 1],
    ["stop", 1],
    ["spawn", 2],
  ]);
  assert.equal(main.ctx.server.id, 2);
});

test("a failed rebind on the new port is reconciled by the next successful start", async (t) => {
  const main = createLocalSpaceShell(t);
  installWindow(main);
  const loads = [];
  const created = [];
  const oldPage = createFakePage();
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), enabled({ port: 7443 })),
  );
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.activeKey = null;
  main.ctx.server = { pid: 1 };
  main.ctx.localUrl = "http://neha-abc.localhost:7337/";
  main.ctx.localOrigin = "http://neha-abc.localhost:7337";
  main.ctx.localListening = "http://127.0.0.1:7337";
  main.ctx.showMainWindow = () => {};
  main.ctx.stopSpace = async () => {
    main.ctx.server = undefined;
  };
  let attempts = 0;
  main.ctx.startSpace = async () => {
    attempts += 1;
    if (attempts === 1) {
      const error = new Error("bind failed");
      error.portConflict = true;
      throw error;
    }
    main.ctx.server = { pid: 2 };
    return {
      child: main.ctx.server,
      listening: "http://127.0.0.1:7443",
      setup: null,
      browser: null,
    };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7443";
  main.ctx.createView = (url) => {
    created.push(url);
    return { setBounds: () => {}, webContents: createFakePage({ loads }) };
  };
  main.ctx.spaces.set("local", {
    key: "local",
    url: main.ctx.localUrl,
    origin: main.ctx.localOrigin,
    online: true,
    waiting: 0,
    lastUsed: 0,
    view: { setBounds: () => {}, webContents: oldPage },
  });

  // The running Space on A cannot rebind on B.
  const failed = await main.ctx.restartLocalSpace().then(
    () => null,
    (error) => error,
  );
  assert.ok(failed, "the restart fails on the taken port");
  assert.equal(main.ctx.localUrl, null);
  assert.equal(
    main.ctx.spaces.get("local").origin,
    "http://neha-abc.localhost:7337",
    "the entry still names A until a start succeeds",
  );

  // Try again starts the child directly, with no restart to reconcile it.
  await main.ctx.ensureLocalSpace();
  assert.equal(main.ctx.localUrl, "http://neha-abc.localhost:7443/");
  const entry = main.ctx.spaces.get("local");
  assert.equal(entry.url, "http://neha-abc.localhost:7443/");
  assert.equal(entry.origin, "http://neha-abc.localhost:7443");
  assert.equal(entry.online, false, "the next show reloads the reconciled view");
  assert.deepEqual(created, ["http://neha-abc.localhost:7443/"]);
  assert.equal(oldPage.destroyed, true);

  // Connect phone then loads B, never the retained A.
  await main.ctx.connectPhoneFromMenu();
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
  main.ctx.server = {};
  main.ctx.updateSleepPrevention();
  assert.deepEqual(calls, [["start", "prevent-app-suspension"]]);

  const starting = main.ctx.startSpace();
  child.exitCode = 1;
  child.emit("exit", 1, null);
  child.emit("close", 1, null);
  await starting.catch(() => {});
  assert.deepEqual(calls.at(-1), ["stop", 5], "the blocker does not outlive the failed child");
  assert.equal(main.ctx.sleepBlocker.active(), false);
});

test("a restart racing quit leaves no child behind and no later start", async (t) => {
  const main = createLocalSpaceShell(t);
  const calls = [];
  let releaseStop;
  const stopGate = new Promise((resolve) => {
    releaseStop = resolve;
  });
  main.ctx.computerControllers = new Map();
  main.ctx.quitting = false;
  main.ctx.server = { pid: 1 };
  main.ctx.startSpace = async () => {
    calls.push("start");
    return { child: {}, listening: "http://127.0.0.1:7443", setup: null, browser: null };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7443";
  main.ctx.stopSpace = async () => {
    calls.push("stop");
    await stopGate;
    main.ctx.server = undefined;
  };

  const restarting = main.ctx.restartLocalSpace();
  await flush();
  assert.equal(calls.includes("stop"), true, "the restart reached its stop");

  main.ctx.quitting = true;
  let cleaned = false;
  const cleaning = main.ctx.cleanup().then(() => {
    cleaned = true;
  });
  await flush();
  assert.equal(cleaned, false, "cleanup waits for the in-flight restart");
  assert.equal(calls.includes("start"), false, "no child starts after quit");

  releaseStop();
  await Promise.all([restarting, cleaning]);
  assert.equal(calls.includes("start"), false, "the aborted restart never spawned");
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.hasLocalServices(), false);
  assert.equal(main.ctx.localSpaceNeedsStart, false);

  // A start attempted after quit is refused instead of spawning behind cleanup.
  const before = calls.filter((call) => call === "start").length;
  await assert.rejects(main.ctx.ensureLocalSpace(), /quitting/);
  assert.equal(calls.filter((call) => call === "start").length, before);
});

test("a restart racing backup recovery settles without deadlock and clears the old address", async (t) => {
  const main = createLocalSpaceShell(t);
  const calls = [];
  let releaseStop;
  const stopGate = new Promise((resolve) => {
    releaseStop = resolve;
  });
  main.ctx.computerControllers = new Map();
  main.ctx.quitting = false;
  main.ctx.server = { pid: 1 };
  main.ctx.localUrl = "http://neha-abc.localhost:7443/";
  main.ctx.localOrigin = "http://neha-abc.localhost:7443";
  main.ctx.localListening = "http://127.0.0.1:7443";
  main.ctx.startSpace = async () => {
    calls.push("start");
    return { child: {}, listening: "http://127.0.0.1:7443", setup: null, browser: null };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7443";
  main.ctx.stopSpace = async () => {
    calls.push("stop");
    await stopGate;
    main.ctx.server = undefined;
  };

  const restarting = main.ctx.restartLocalSpace();
  await flush();
  assert.equal(calls.includes("stop"), true, "the restart reached its stop");

  let releaseRestore;
  const restoreBarrier = new Promise((resolve) => {
    releaseRestore = resolve;
  });
  main.ctx.localSpaceRestoreTask = restoreBarrier;
  let quiesced = false;
  const quiescing = main.ctx.quiesce().then(() => {
    quiesced = true;
  });
  await flush();
  assert.equal(quiesced, false, "quiesce waits for the in-flight restart");
  assert.equal(calls.includes("start"), false, "no child starts during restore");

  releaseStop();
  const [restarted] = await Promise.all([restarting, quiescing]);
  assert.equal(restarted, false);
  assert.equal(quiesced, true);
  assert.equal(calls.includes("start"), false, "the aborted restart never spawned");
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.localUrl, null);
  assert.equal(main.ctx.localOrigin, null);
  assert.equal(main.ctx.localListening, undefined);
  assert.equal(main.ctx.hasLocalServices(), false);
  assert.equal(main.ctx.localSpaceNeedsStart, false);

  main.ctx.localSpaceRestoreTask = null;
  releaseRestore();
});

test("a replaced child's late relay line cannot overwrite the new relay state", async (t) => {
  const { child, main } = spawningShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), relay()));
  writeRelayTokenFile(main);
  main.ctx.READY_GRACE_MS = 0;
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://old.relay.example.com\n");
  await flush();
  const view = () => main.ctx.remoteAccessView();
  assert.equal(view().relayOrigin, "https://old.relay.example.com");

  // The child has exited (stdout may still drain) and a replacement child is
  // already connecting; the old child's trailing line must not win.
  child.exitCode = 1;
  child.emit("exit", 1, null);
  main.ctx.server = { pid: 2 };
  main.ctx.relayReporter.connecting();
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
  main.ctx.READY_GRACE_MS = 0;
  main.ctx.launcherView = {
    webContents: {
      isDestroyed: () => false,
      send: (...args) => launcherSent.push(args),
    },
  };
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  const view = () => main.ctx.remoteAccessView();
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
  main.ctx.READY_GRACE_MS = 0;
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected not-a-valid-origin\n");
  await flush();
  await flush();
  const view = main.ctx.remoteAccessView();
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
  main.ctx.READY_GRACE_MS = 0;
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  child.stdout.write("Relay status: disconnected\n");
  await flush();
  releaseProbe();
  await flush();
  await flush();
  const view = main.ctx.remoteAccessView();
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
  main.ctx.READY_GRACE_MS = 0;
  main.ctx.launcherView = {
    webContents: {
      isDestroyed: () => false,
      send: (...args) => launcherSent.push(args),
    },
  };
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  assert.equal(launcherSent.length, 0, "a proxy child's relay line is ignored");

  // Even if the saved mode later changes while this child keeps running, no
  // relay state was recorded behind its back.
  main.ctx.model = withRemoteAccess(main.ctx.model, relay());
  const view = main.ctx.remoteAccessView();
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
  main.ctx.READY_GRACE_MS = 0;
  main.ctx.launcherView = {
    webContents: {
      isDestroyed: () => false,
      send: (...args) => launcherSent.push(args),
    },
  };
  const starting = main.ctx.startSpace();
  child.stdout.write("Neha is listening on http://127.0.0.1:7336\n");
  await starting;
  child.stdout.write("Relay status: connected https://abc.relay.example.com\n");
  await flush();
  const view = () => main.ctx.remoteAccessView();
  assert.equal(view().relayStatus, "connected");

  // Hold the child open while the stop is in flight: clearing the relay state
  // before ctx.server would report a running Space with no relay status.
  child.kill = () => {
    child.killed = true;
  };
  const stopping = main.ctx.stopSpace();
  await flush();
  assert.equal(Boolean(main.ctx.server), true);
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
  assert.equal(main.ctx.server, undefined);
  assert.equal(view().running, false);
  assert.equal(view().relayStatus, null);
  assert.equal(view().relayProbeStatus, null);
  assert.equal(view().relayProbeReason, null);
  assert.equal(launcherSent.at(-1)[1].running, false);
});
