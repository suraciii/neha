// Direct (self-hosted P2P) Spaces: bridge pairing, cookies, restart, cleanup,
// and the bridge address a direct Space view loads.
const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { PassThrough } = require("node:stream");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { parseDescriptor } = require("../src/direct");
const selection = require("../src/selection");
const { fakePid, flush, loadMain } = require("./support/main-harness");

for (const pid of [6200, 6201, 6202, 6203, 6204]) fakePid(pid);

const SLUG = "abcdefgh12345678";
const PEER_KEY = `https://${SLUG}.p2p.neha.invalid`;
const SPACE_URL = `${PEER_KEY}/`;
const CODE = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";

function plain(value) {
  return JSON.parse(JSON.stringify(value));
}

function fakeBridgeChild(pid) {
  const child = new EventEmitter();
  child.pid = fakePid(pid);
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.stdout = new PassThrough();
  child.stderr = new PassThrough();
  child.kill = (signal = "SIGTERM") => {
    if (child.exitCode !== null || child.signalCode !== null) return;
    child.killed = true;
    child.signalCode = signal;
    setImmediate(() => {
      child.emit("exit", null, signal);
      child.emit("close", null, signal);
    });
  };
  return child;
}

/**
 * A fake `neha bridge`: it captures the private code file, writes the state
 * and descriptor files a real bridge would, and stays alive until killed.
 */
function bridgeSpawner({ fail = false } = {}) {
  const spawns = [];
  let port = 5200;
  const spawn = (command, args, options) => {
    const flag = (name) => {
      const index = args.indexOf(name);
      return index >= 0 ? args[index + 1] : null;
    };
    const entry = {
      command,
      args: [...args],
      options,
      descriptorFile: flag("--descriptor-file"),
      stateFile: flag("--state-file"),
      codeFile: flag("--connect-code-file"),
      code: null,
      codeMode: null,
      child: null,
    };
    if (entry.codeFile !== null) {
      entry.code = fs.readFileSync(entry.codeFile, "utf8");
      entry.codeMode = fs.statSync(entry.codeFile).mode & 0o777;
    }
    const child = fakeBridgeChild(6201 + spawns.length);
    entry.child = child;
    spawns.push(entry);
    if (fail) {
      setImmediate(() => {
        child.stderr.write("Error: the Space refused the direct pairing\n");
        child.exitCode = 1;
        child.emit("exit", 1, null);
        child.emit("close", 1, null);
      });
      return child;
    }
    const paired = entry.codeFile !== null;
    setImmediate(() => {
      if (paired) {
        fs.writeFileSync(
          entry.stateFile,
          JSON.stringify({ endpoint_id: SLUG, cookie_name: "neha_host" }),
          { mode: 0o600 },
        );
      }
      port += 1;
      const descriptor = {
        version: 1,
        url: `http://neha-peer-${SLUG}.localhost:${port}`,
        gate_cookie: `_neha_bridge_gate=gate-secret-${port}`,
        peer_origin: `https://${SLUG}.p2p.neha.invalid`,
        cookie_name: "neha_host",
        token: paired ? "host-session-token" : null,
        account: paired ? { display_name: "Ada" } : null,
        space: { id: "space-1", address: "home", name: "Home" },
        direct: { endpoint_id: "target-endpoint" },
      };
      fs.writeFileSync(entry.descriptorFile, JSON.stringify(descriptor), { mode: 0o600 });
    });
    return child;
  };
  return { spawn, spawns };
}

function setup(t, spawner) {
  const main = loadMain(t, {
    childProcess: {
      spawn: spawner.spawn,
      spawnSync: require("node:child_process").spawnSync,
    },
  });
  const { context } = main;
  // Keep the bridge waits short and child termination deterministic.
  context.DIRECT_BRIDGE_TIMEOUT_MS = 500;
  context.DIRECT_DESCRIPTOR_POLL_MS = 5;
  context.DIRECT_STOP_TIMEOUT_MS = 50;
  context.killTree = (child, signal = "SIGTERM") => child?.kill?.(signal);
  const shown = [];
  context.showSpace = async (key) => {
    shown.push(key);
    return true;
  };
  context.showLauncher = async () => {};
  return { main, context, shown };
}

/** Gives the shell persistent in-memory partitions so cookie isolation is observable. */
function installPartitions(main) {
  const partitions = new Map();
  main.electron.session.fromPartition = (name) => {
    if (!partitions.has(name)) {
      const cookies = new Map();
      const sets = [];
      const removes = [];
      const clears = [];
      const permissions = { request: 0, check: 0 };
      const session = {
        name,
        cookies: {
          get: async () => [...cookies.values()].map((cookie) => ({ ...cookie })),
          set: async (details) => {
            const cookie = { ...details, partition: name };
            cookies.set(details.name, cookie);
            sets.push(cookie);
          },
          remove: async (url, cookieName) => {
            removes.push({ url, name: cookieName });
            cookies.delete(cookieName);
          },
        },
        clearStorageData: async (options) => {
          clears.push({ name, options });
          cookies.clear();
        },
        setPermissionRequestHandler: () => {
          permissions.request += 1;
        },
        setPermissionCheckHandler: () => {
          permissions.check += 1;
        },
      };
      partitions.set(name, { name, session, cookies, sets, removes, clears, permissions });
    }
    return partitions.get(name).session;
  };
  return partitions;
}

async function connectDirect(main, input) {
  const frame = {
    url: "neha://ui/desktop.html",
    processId: 1,
    routingId: 1,
    isDestroyed: () => false,
  };
  const sender = { isDestroyed: () => false, send: () => {}, mainFrame: frame };
  main.context.__directSender = sender;
  vm.runInContext("launcherView = { webContents: __directSender }; registerIpc();", main.context);
  const handler = main.ipc.get(CHANNELS.connectRemote);
  return handler({ sender, senderFrame: frame }, input);
}

test("pairs a direct Space, sets exact-origin bridge cookies, and restarts from saved state", async (t) => {
  const spawner = bridgeSpawner();
  const { main, context, shown } = setup(t, spawner);
  const partitions = installPartitions(main);
  context.process.env.NEHA_DIRECT_RELAY = "https://stale-direct-relay.example.com";
  context.process.env.NEHA_DIRECT_RELAY_TOKEN = "stale-direct-relay-token";

  assert.deepEqual(plain(await connectDirect(main, ` ${CODE} `)), { ok: true });

  assert.equal(spawner.spawns.length, 1);
  const first = spawner.spawns[0];
  const firstBridge = first.args.indexOf("bridge");
  assert.ok(firstBridge >= 0, "the bridge command is called");
  assert.deepEqual(first.args.slice(firstBridge + 1, firstBridge + 7), [
    "--connect-code-file",
    first.codeFile,
    "--state-file",
    first.stateFile,
    "--descriptor-file",
    first.descriptorFile,
  ]);
  assert.deepEqual(first.args.slice(firstBridge + 7), ["--device-name", "Neha Desktop"]);
  assert.equal(
    first.args.some((argument) => argument.includes("neha-connect/1:")),
    false,
    "the code never rides on argv",
  );
  assert.equal(first.code, `${CODE}\n`);
  if (process.platform !== "win32") assert.equal(first.codeMode, 0o600);
  assert.equal(first.options.env.NEHA_DIRECT_RELAY, undefined);
  assert.equal(first.options.env.NEHA_DIRECT_RELAY_TOKEN, undefined);
  assert.equal(first.options.env.NEHA_COMPUTER_HOME, context.computerHome());

  // The code is spent and removed; the pairing state stays private.
  assert.equal(fs.existsSync(first.codeFile), false);
  assert.equal(fs.existsSync(first.stateFile), false);
  assert.equal(fs.existsSync(first.descriptorFile), false);
  const directDir = path.join(context.userDataDir(), "direct");
  const stateFile = path.join(directDir, `${SLUG}.state.json`);
  assert.equal(fs.existsSync(stateFile), true);
  if (process.platform !== "win32") assert.equal(fs.statSync(stateFile).mode & 0o777, 0o600);
  const sessionFile = path.join(directDir, `${SLUG}.session`);
  assert.deepEqual(fs.readdirSync(directDir).sort(), [`${SLUG}.session`, `${SLUG}.state.json`]);
  assert.equal(fs.readFileSync(sessionFile, "utf8"), "host-session-token");
  if (process.platform !== "win32") assert.equal(fs.statSync(sessionFile).mode & 0o777, 0o600);

  const saved = context.model.remotes[0];
  assert.equal(saved.url, SPACE_URL);
  assert.equal(saved.name, "Home");
  assert.deepEqual(plain(saved.direct), {
    version: 1,
    peerOrigin: PEER_KEY,
    stateFile,
    cookieName: "neha_host",
    spaceId: "space-1",
    spaceAddress: "home",
    spaceName: "Home",
  });
  assert.equal(context.model.last, PEER_KEY);
  assert.deepEqual(shown, [PEER_KEY]);

  const bridgeUrl = `http://neha-peer-${SLUG}.localhost:5201`;
  const partition = partitions.get(`persist:direct-${SLUG}`);
  assert.ok(partition, "the direct Space uses its own isolated session partition");
  assert.equal(main.cookiesSet.length, 0, "the default session stores no direct Space cookie");
  const gate = partition.sets.find((cookie) => cookie.name === "_neha_bridge_gate");
  assert.equal(gate.url, `${bridgeUrl}/`);
  assert.equal(gate.value, "gate-secret-5201");
  assert.equal(gate.path, "/");
  assert.equal(gate.httpOnly, true);
  assert.equal(gate.secure, false);
  assert.equal(gate.sameSite, "strict");
  const host = partition.sets.find((cookie) => cookie.name === "neha_host");
  assert.equal(host.url, `${bridgeUrl}/`);
  assert.equal(host.value, "host-session-token");
  assert.equal(host.httpOnly, true);
  assert.equal(host.sameSite, "strict");
  assert.ok(host.expirationDate > Date.now() / 1000, "the Host session survives an app restart");
  assert.equal(
    main.logLines.some((line) => line.includes(CODE) || line.includes("host-session-token")),
    false,
  );
  assert.equal(context.directSessionFor(saved.direct), partition.session);
  const other = context.directSessionFor({ peerOrigin: "https://otherspace1234.p2p.neha.invalid" });
  assert.ok(other);
  assert.notEqual(other, partition.session);
  assert.notEqual(other, main.electron.session.defaultSession);
  assert.deepEqual(await other.cookies.get(), []);

  // An already running bridge is reused without spawning another.
  assert.deepEqual(await context.ensureDirectSpace(PEER_KEY), { key: PEER_KEY, url: bridgeUrl });
  assert.equal(spawner.spawns.length, 1);

  // A crashed bridge is cleaned up; the next open restarts it from saved state
  // only, and a fresh gate cookie replaces the old one without a new session.
  const firstChild = first.child;
  firstChild.exitCode = 1;
  firstChild.emit("exit", 1, null);
  firstChild.emit("close", 1, null);
  await flush();
  assert.equal(context.hasDirectBridges(), false);
  const restarted = await context.ensureDirectSpace(PEER_KEY);
  const restartedUrl = `http://neha-peer-${SLUG}.localhost:5202`;
  assert.deepEqual(restarted, { key: PEER_KEY, url: restartedUrl });
  assert.equal(spawner.spawns.length, 2);
  const second = spawner.spawns[1];
  assert.equal(second.codeFile, null);
  assert.equal(second.options.env.NEHA_DIRECT_SESSION_FILE, sessionFile);
  assert.equal(fs.readFileSync(sessionFile, "utf8"), "host-session-token");
  const secondBridge = second.args.indexOf("bridge");
  assert.ok(secondBridge >= 0);
  assert.deepEqual(second.args.slice(secondBridge), [
    "bridge",
    "--state-file",
    stateFile,
    "--descriptor-file",
    path.join(directDir, `${SLUG}.descriptor.json`),
  ]);
  const hostSets = partition.sets.filter((cookie) => cookie.name === "neha_host");
  assert.equal(hostSets.length, 1, "restart keeps the persisted Host session cookie");
  const gates = partition.sets.filter((cookie) => cookie.name === "_neha_bridge_gate");
  assert.equal(gates.at(-1).url, `${restartedUrl}/`);
  assert.equal(gates.at(-1).value, "gate-secret-5202");
  assert.equal(context.model.remotes[0].url, SPACE_URL);
  assert.equal(context.model.last, PEER_KEY);

  // Quit stops the child and keeps the saved pairing for the next launch.
  await context.stopAllDirectBridges();
  assert.equal(second.child.killed, true);
  assert.equal(context.hasDirectBridges(), false);
  assert.equal(fs.existsSync(stateFile), true);

  // Removing the Space stops its running bridge, clears its cookies, and
  // deletes its pairing state.
  const third = await context.ensureDirectSpace(PEER_KEY);
  assert.equal(third.url, `http://neha-peer-${SLUG}.localhost:5203`);
  assert.equal(spawner.spawns.length, 3);
  assert.deepEqual(plain(await context.removeSpace(PEER_KEY)), { ok: true });
  assert.equal(spawner.spawns[2].child.killed, true);
  assert.equal(context.hasDirectBridges(), false);
  assert.equal(fs.existsSync(stateFile), false);
  assert.equal(fs.existsSync(sessionFile), false);
  assert.equal(fs.existsSync(path.join(directDir, `${SLUG}.descriptor.json`)), false);
  assert.equal(context.model.remotes.length, 0);
  assert.deepEqual(partition.cookies.size, 0, "removal clears the Space's partition cookies");
  assert.deepEqual(partition.removes.map((entry) => entry.name).sort(), [
    "_neha_bridge_gate",
    "neha_host",
  ]);
  assert.equal(partition.clears.length, 1);
  assert.deepEqual(
    main.sessionCookies.map((cookie) => cookie.name),
    [],
  );
});

test("a refused direct pairing removes its code and staging files, and a cancelled one starts nothing", async (t) => {
  const failing = bridgeSpawner({ fail: true });
  const failed = setup(t, failing);
  await assert.rejects(failed.context.pairDirectSpace(CODE), /refused the direct pairing/);
  const failedDir = path.join(failed.context.userDataDir(), "direct");
  assert.deepEqual(fs.readdirSync(failedDir), []);
  assert.equal(failed.context.model.remotes.length, 0);
  assert.equal(failed.context.hasDirectBridges(), false);
  assert.equal(failing.spawns.length, 1);
  assert.equal(fs.existsSync(failing.spawns[0].codeFile), false);
  assert.equal(
    failed.main.logLines.some((line) => line.includes(CODE)),
    false,
  );
  // The same failure through the trusted connect endpoint carries the
  // operation-level code beside the raw error sentence.
  const handled = plain(await connectDirect(failed.main, CODE));
  assert.equal(handled.ok, false);
  assert.equal(handled.code, "spaces.add.failed");
  assert.match(handled.message, /refused the direct pairing/);
  assert.equal(failing.spawns.length, 2);

  const spawning = bridgeSpawner();
  const cancelled = setup(t, spawning);
  assert.deepEqual(await cancelled.context.pairDirectSpace(CODE, () => false), { ok: false });
  assert.equal(spawning.spawns.length, 1);
  assert.equal(spawning.spawns[0].child.killed, true);
  assert.equal(cancelled.context.model.remotes.length, 0);
  assert.equal(cancelled.context.hasDirectBridges(), false);
  assert.deepEqual(fs.readdirSync(path.join(cancelled.context.userDataDir(), "direct")), []);
});

test("validates the bridge descriptor before trusting any of it", () => {
  const good = {
    version: 1,
    url: "http://neha-peer-abcdefgh12345678.localhost:5201",
    gate_cookie: "_neha_bridge_gate=gate-secret",
    peer_origin: "https://abcdefgh12345678.p2p.neha.invalid",
    cookie_name: "neha_host",
    token: "session-token",
    account: { display_name: "Ada" },
    space: { id: "space-1", address: "home", name: "Home" },
    direct: {},
  };
  const parsed = parseDescriptor(good);
  assert.equal(parsed.url, "http://neha-peer-abcdefgh12345678.localhost:5201");
  assert.equal(parsed.peerOrigin, "https://abcdefgh12345678.p2p.neha.invalid");
  assert.equal(parsed.slug, "abcdefgh12345678");
  assert.equal(parsed.gate, "gate-secret");
  assert.equal(parsed.cookieName, "neha_host");
  assert.equal(parsed.token, "session-token");
  assert.deepEqual(parsed.space, { id: "space-1", address: "home", name: "Home" });

  for (const override of [
    { version: 2 },
    { url: "https://neha-peer-abcdefgh12345678.localhost:5201" },
    { url: "http://evil.example:5201" },
    { url: "http://neha-peer-abcdefgh12345678.localhost:5201/path" },
    { peer_origin: "https://other.p2p.neha.invalid" },
    { peer_origin: "http://abcdefgh12345678.p2p.neha.invalid" },
    { gate_cookie: "_other=secret" },
    { cookie_name: "bad name" },
    { token: "" },
    { token: "has space" },
  ]) {
    assert.throws(() => parseDescriptor({ ...good, ...override }), JSON.stringify(override));
  }
});

test("a direct Space view loads the running bridge origin while the saved key stays stable", async (t) => {
  const views = [];
  const loaded = [];
  class FakeWebContentsView {
    constructor(options) {
      this.options = options;
      this.currentUrl = "";
      this.bounds = null;
      this.closed = false;
      views.push(this);
      this.webContents = {
        setWindowOpenHandler: () => {},
        on: () => {},
        isDestroyed: () => this.closed,
        loadURL: async (url) => {
          this.currentUrl = url;
          loaded.push(url);
        },
        getURL: () => this.currentUrl,
        send: () => {},
        close: () => {
          this.closed = true;
        },
      };
    }
    setBounds(bounds) {
      this.bounds = bounds;
    }
    setBackgroundColor() {}
  }
  const main = loadMain(t, { WebContentsView: FakeWebContentsView });
  const { context } = main;
  const partitions = installPartitions(main);
  const direct = {
    version: 1,
    peerOrigin: PEER_KEY,
    stateFile: path.join(context.userDataDir(), "direct", `${SLUG}.state.json`),
    cookieName: "neha_host",
  };
  context.model = selection.withRemote(selection.emptyModel(), SPACE_URL, {
    direct,
    name: "Home",
  });
  const bridgeUrl = `http://neha-peer-${SLUG}.localhost:6001`;
  const ensured = [];
  context.ensureDirectSpace = async (key) => {
    ensured.push(key);
    return { key, url: bridgeUrl };
  };
  const children = [];
  context.mainWindow = {
    isDestroyed: () => false,
    isVisible: () => true,
    getContentSize: () => [900, 700],
    setTitle: () => {},
    contentView: {
      addChildView: (view) => {
        if (!children.includes(view)) children.push(view);
      },
      removeChildView: (view) => {
        const index = children.indexOf(view);
        if (index >= 0) children.splice(index, 1);
      },
    },
  };
  context.watchTitle = () => {};
  context.applyWindowTitle = () => {};
  context.installMenu = () => {};
  context.pushAttention = () => {};
  context.maybeCapture = () => {};

  assert.equal(await context.showSpace(PEER_KEY), true);
  assert.deepEqual(ensured, [PEER_KEY]);
  assert.equal(loaded.length, 1);
  assert.equal(loaded[0], bridgeUrl);
  const entry = context.spaces.get(PEER_KEY);
  assert.ok(entry);
  assert.equal(entry.url, bridgeUrl);
  assert.equal(entry.origin, bridgeUrl);
  assert.equal(entry.direct.peerOrigin, PEER_KEY);
  const partition = partitions.get(`persist:direct-${SLUG}`);
  assert.ok(partition);
  assert.equal(views.length, 1);
  assert.equal(views[0].options.webPreferences.session, partition.session);
  assert.equal(partition.permissions.request, 1);
  assert.equal(partition.permissions.check, 1);
  // The saved row keeps its canonical origin, not the ephemeral bridge port.
  assert.equal(context.model.remotes[0].url, SPACE_URL);
  assert.equal(context.model.last, PEER_KEY);

  // When a restart gives a new bridge port, the next show loads the new origin.
  const nextBridgeUrl = `http://neha-peer-${SLUG}.localhost:6002`;
  context.ensureDirectSpace = async (key) => ({ key, url: nextBridgeUrl });
  assert.equal(await context.showSpace(PEER_KEY), true);
  assert.equal(loaded.at(-1), nextBridgeUrl);
  assert.equal(views.length, 2);
  assert.equal(views[0].closed, true);
  assert.equal(views[1].options.webPreferences.session, partition.session);
  assert.equal(context.spaces.get(PEER_KEY).url, nextBridgeUrl);
  assert.equal(context.spaces.get(PEER_KEY).origin, nextBridgeUrl);
});
