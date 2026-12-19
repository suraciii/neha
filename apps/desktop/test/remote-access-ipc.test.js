// The trusted Remote Access IPC surface and the Space-page boundary.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { emptyModel, emptyRemoteAccess, withLocal, withRemoteAccess } = require("../src/selection");
const { flush, loadMain } = require("./support/main-harness");

const LAUNCHER = "neha://ui/desktop.html?remote-access=1";
const ENABLED = {
  enabled: true,
  mode: "proxy",
  relayUrl: "",
  externalOrigin: "https://my-pc.tailnet.ts.net",
  port: 7443,
  preventSleep: true,
  trustedProxies: "127.0.0.1,::1",
};
const RELAY = {
  enabled: true,
  mode: "relay",
  relayUrl: "https://relay.example.com",
  externalOrigin: "",
  port: 7337,
  preventSleep: true,
  trustedProxies: "127.0.0.1,::1",
};

/** The fenced token path inside one shell's NEHA_HOME. */
function tokenFile(home) {
  return path.join(home, "space", "host", "relay-token");
}

/** The directory that temporarily holds a token write. */
function tokenDir(home) {
  return path.dirname(tokenFile(home));
}

/** A temporary desktop profile the test removes when it ends. */
function tempHome(t) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-desktop-ipc-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  return home;
}

/** A real fs whose rmSync refuses one legacy token path while `state.fail` is set. */
function guardedLegacyRemoval(legacy, state) {
  return new Proxy(fs, {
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
}

/** A VM-realm object as a plain host-realm value for deepEqual. */
function plain(value) {
  return JSON.parse(JSON.stringify(value));
}

function register(main) {
  vm.runInContext("registerIpc()", main.context);
  return main.ipc;
}

/** A sender the shell itself created for the trusted launcher. */
function trustedSender(main) {
  const mainFrame = {
    url: LAUNCHER,
    processId: 41,
    routingId: 7,
    isDestroyed: () => false,
  };
  const webContents = {
    isDestroyed: () => false,
    send: () => {},
    getURL: () => LAUNCHER,
    mainFrame,
  };
  main.context.__launcher = webContents;
  vm.runInContext("launcherView = { webContents: __launcher };", main.context);
  return { sender: webContents, senderFrame: mainFrame };
}

/** A sender that belongs to a Space page, not to the shell's own pages. */
function spaceSender(main) {
  const mainFrame = {
    url: "http://neha-abc.localhost:7337/",
    processId: 42,
    routingId: 9,
    isDestroyed: () => false,
  };
  const webContents = {
    isDestroyed: () => false,
    send: () => {},
    getURL: () => mainFrame.url,
    mainFrame,
  };
  main.context.__spacePage = webContents;
  vm.runInContext(
    `
      spaces.set("local", {
        key: "local",
        url: "http://neha-abc.localhost:7337/",
        origin: "http://neha-abc.localhost:7337",
        online: true,
        view: { webContents: __spacePage },
      });
    `,
    main.context,
  );
  return { sender: webContents, senderFrame: mainFrame };
}

test("Remote Access IPC refuses a Space-page sender", async (t) => {
  let probed = 0;
  const main = loadMain(t, {
    fetch: async () => {
      probed += 1;
      return new Response("ok", { status: 200 });
    },
  });
  const handlers = register(main);
  const trusted = trustedSender(main);
  const space = spaceSender(main);

  assert.equal(await handlers.get(CHANNELS.remoteAccess)(space), null);
  assert.deepEqual(await handlers.get(CHANNELS.remoteAccessSet)(space, ENABLED), {
    ok: false,
    message: "this page cannot change Remote Access",
  });
  assert.deepEqual(await handlers.get(CHANNELS.remoteAccessTest)(space, ENABLED.externalOrigin), {
    ok: false,
    reason: "invalid",
  });
  assert.equal(probed, 0, "a Space page never reaches the probe");

  // A missing frame and a subframe of the genuine launcher are refused even
  // though their owning webContents is trusted.
  assert.equal(await handlers.get(CHANNELS.remoteAccess)({ sender: trusted.sender }), null);
  assert.deepEqual(
    await handlers.get(CHANNELS.remoteAccessSet)({ sender: trusted.sender }, ENABLED),
    { ok: false, message: "this page cannot change Remote Access" },
  );
  const subframe = {
    url: LAUNCHER,
    processId: trusted.senderFrame.processId,
    routingId: trusted.senderFrame.routingId + 1,
    isDestroyed: () => false,
  };
  assert.equal(
    await handlers.get(CHANNELS.remoteAccess)({ sender: trusted.sender, senderFrame: subframe }),
    null,
  );
  const destroyed = {
    ...trusted.senderFrame,
    isDestroyed: () => true,
  };
  assert.equal(
    await handlers.get(CHANNELS.remoteAccess)({ sender: trusted.sender, senderFrame: destroyed }),
    null,
  );

  // The trusted launcher still gets its own view. macOS keeps running when
  // the window closes by default; Windows hides to its tray the same way;
  // Linux quits with the window.
  const keepsRunning = ["darwin", "win32"].includes(main.context.process.platform);
  assert.deepEqual(plain(await handlers.get(CHANNELS.remoteAccess)(trusted)), {
    ...emptyRemoteAccess(),
    localOrigin: null,
    running: false,
    quitOnClose: !keepsRunning,
    hasRelayToken: false,
    relayStatus: null,
    relayOrigin: null,
    relayLatencyMs: null,
    relayProbeStatus: null,
    relayProbeReason: null,
  });
});

test("the trusted launcher saves, tests, and turns off Remote Access", async (t) => {
  let probes = 0;
  const main = loadMain(t, {
    fetch: async () => {
      probes += 1;
      return new Response("ok", { status: 200 });
    },
  });
  const handlers = register(main);
  const launcher = trustedSender(main);

  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...ENABLED,
    // The page may paste a trailing slash; the saved form never keeps it.
    externalOrigin: "https://my-pc.tailnet.ts.net/",
  });
  assert.equal(saved.ok, true);
  const keepsRunning = ["darwin", "win32"].includes(main.context.process.platform);
  assert.deepEqual(plain(saved.view), {
    ...ENABLED,
    localOrigin: null,
    running: false,
    quitOnClose: !keepsRunning,
    hasRelayToken: false,
    relayStatus: null,
    relayOrigin: null,
    relayLatencyMs: null,
    relayProbeStatus: null,
    relayProbeReason: null,
  });
  const file = path.join(main.home, "desktop-space.json");
  const body = JSON.parse(fs.readFileSync(file, "utf8"));
  assert.deepEqual(body.remoteAccess, ENABLED);
  // Remote Access is saved even before a Local Space is in the list, and
  // saving it must not fabricate one.
  assert.equal(body.local, undefined);

  // An empty proxy list is a real setting: trust no proxy.
  const emptyProxies = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...ENABLED,
    trustedProxies: "",
  });
  assert.equal(emptyProxies.ok, true);
  assert.equal(emptyProxies.view.trustedProxies, "");
  assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).remoteAccess.trustedProxies, "");

  const refused = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...ENABLED,
    externalOrigin: "http://my-pc.tailnet.ts.net",
  });
  assert.equal(refused.ok, false);
  assert.match(refused.message, /https/);
  assert.equal(
    plain(await handlers.get(CHANNELS.remoteAccess)(launcher)).externalOrigin,
    ENABLED.externalOrigin,
    "a refusal does not touch the saved settings",
  );

  const tested = await handlers.get(CHANNELS.remoteAccessTest)(launcher);
  assert.equal(tested.ok, true);
  assert.ok(Number.isInteger(tested.latencyMs));
  assert.equal(probes, 1);

  assert.deepEqual(await handlers.get(CHANNELS.remoteAccessTest)(launcher, "https://localhost"), {
    ok: false,
    reason: "invalid",
  });
  // An emptied field is invalid; it must not silently probe the erased address.
  assert.deepEqual(await handlers.get(CHANNELS.remoteAccessTest)(launcher, ""), {
    ok: false,
    reason: "invalid",
  });
  assert.equal(probes, 1);

  const off = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...ENABLED,
    enabled: false,
    externalOrigin: "",
    preventSleep: false,
  });
  assert.equal(off.ok, true);
  assert.equal(off.view.enabled, false);
  assert.equal(off.view.preventSleep, false);
  assert.equal(off.view.externalOrigin, ENABLED.externalOrigin, "disable keeps the last address");
});

test("a saved change restarts a running Local Space once and reports the new state", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  let restarts = 0;
  main.context.__restart = () => {
    restarts += 1;
  };
  vm.runInContext(
    `
      server = {};
      localOrigin = "http://neha-abc.localhost:7337";
      restartLocalSpace = async () => {
        __restart();
        server = {};
        localOrigin = "http://neha-abc.localhost:7443";
        return true;
      };
    `,
    main.context,
  );

  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, ENABLED);
  assert.equal(saved.ok, true);
  assert.equal(restarts, 1, "one restart applies the new settings");
  assert.equal(plain(saved.view).running, true);
  assert.equal(plain(saved.view).localOrigin, "http://neha-abc.localhost:7443");

  // Saving the same settings again does not restart the Space.
  const again = await handlers.get(CHANNELS.remoteAccessSet)(launcher, ENABLED);
  assert.equal(again.ok, true);
  assert.equal(restarts, 1);
});

test("the Remote Access view reports the effective window-close policy", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  const platform = main.context.process.platform;
  const view = async () => plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  try {
    main.context.process.platform = "darwin";
    vm.runInContext("model = selection.setQuitOnClose(model, false);", main.context);
    assert.equal((await view()).quitOnClose, false, "macOS hides the window");
    vm.runInContext("model = selection.setQuitOnClose(model, true);", main.context);
    assert.equal((await view()).quitOnClose, true, "the macOS preference wins");

    main.context.process.platform = "win32";
    vm.runInContext("model = selection.setQuitOnClose(model, false);", main.context);
    assert.equal((await view()).quitOnClose, false, "Windows hides to the tray");
    vm.runInContext("model = selection.setQuitOnClose(model, true);", main.context);
    assert.equal((await view()).quitOnClose, true, "the Windows preference wins");

    main.context.process.platform = "linux";
    vm.runInContext("model = selection.setQuitOnClose(model, false);", main.context);
    assert.equal((await view()).quitOnClose, true, "Linux always quits with the window");
    vm.runInContext("model = selection.setQuitOnClose(model, true);", main.context);
    assert.equal((await view()).quitOnClose, true, "Linux quits with the window");
  } finally {
    main.context.process.platform = platform;
  }
});

test("saving relay Remote Access requires a token before touching the model and never echoes it", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  const modelFile = path.join(main.home, "desktop-space.json");
  const token = tokenFile(main.home);

  const refused = await handlers.get(CHANNELS.remoteAccessSet)(launcher, RELAY);
  assert.equal(refused.ok, false);
  assert.match(refused.message, /token/i);
  assert.equal(fs.existsSync(modelFile), false, "a refusal does not touch the saved model");
  assert.equal(fs.existsSync(token), false, "a refusal does not create a token file");

  for (const relayToken of [
    "",
    "   ",
    "first\nsecond",
    "first\rsecond",
    "first\0second",
    "\ninvite-token\n",
    " invite-token\n",
    42,
    null,
  ]) {
    const result = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
      ...RELAY,
      relayToken,
    });
    assert.equal(result.ok, false, String(relayToken));
    assert.match(result.message, /token/i);
  }
  assert.equal(fs.existsSync(modelFile), false);
  assert.equal(fs.existsSync(token), false);

  const secret = "  invite-token-secret-123  ";
  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: secret,
  });
  assert.equal(saved.ok, true);
  assert.equal(saved.view.mode, "relay");
  assert.equal(saved.view.relayUrl, "https://relay.example.com");
  assert.equal(saved.view.hasRelayToken, true);
  assert.equal(saved.view.relayStatus, null, "no child is running for a saved config");
  assert.equal(JSON.stringify(saved.view).includes("invite-token-secret-123"), false);
  assert.equal(fs.readFileSync(token, "utf8"), "invite-token-secret-123\n");
  if (process.platform !== "win32") {
    assert.equal(fs.statSync(token).mode & 0o777, 0o600);
  }
  assert.deepEqual(
    fs.readdirSync(tokenDir(main.home)).filter((name) => name.startsWith(".relay-token")),
    [],
    "no temporary token file is left behind",
  );
  const body = JSON.parse(fs.readFileSync(modelFile, "utf8"));
  assert.equal(body.remoteAccess.enabled, true);
  assert.equal(body.remoteAccess.mode, "relay");
  assert.equal(JSON.stringify(body).includes("invite-token-secret-123"), false);
  assert.equal(
    main.logLines.some((line) => line.includes("invite-token-secret-123")),
    false,
    "the token never reaches the logs",
  );

  // Reading the view only reports whether a token exists, never its value.
  const read = plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  assert.equal(read.hasRelayToken, true);
  assert.equal("relayToken" in read, false);
  assert.equal(JSON.stringify(read).includes("invite-token-secret-123"), false);

  // Saving the enabled relay config again reuses the saved token.
  const again = await handlers.get(CHANNELS.remoteAccessSet)(launcher, RELAY);
  assert.equal(again.ok, true);
  assert.equal(again.view.hasRelayToken, true);
  assert.equal(fs.readFileSync(token, "utf8"), "invite-token-secret-123\n");
});

test("a relay token change restarts a running relay Space even when the config is identical", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  let restarts = 0;
  main.context.__restarts = () => {
    restarts += 1;
  };
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      server = { pid: 1 };
      activeKey = null;
      localOrigin = "http://neha-abc.localhost:7337";
      restartLocalSpace = async () => {
        __restarts();
        server = { pid: 2 };
        localOrigin = "http://neha-abc.localhost:7337";
        return true;
      };
    `,
    main.context,
  );
  const save = (relayToken) =>
    handlers.get(CHANNELS.remoteAccessSet)(
      launcher,
      relayToken === undefined ? RELAY : { ...RELAY, relayToken },
    );

  const saved = await save("first-token");
  assert.equal(saved.ok, true);
  assert.equal(restarts, 1, "enabling relay mode with a token restarts the running proxy");
  assert.equal(fs.readFileSync(tokenFile(main.home), "utf8"), "first-token\n");

  const unchanged = await save(undefined);
  assert.equal(unchanged.ok, true);
  assert.equal(restarts, 1, "an identical relay save without a new token does not restart");

  const changed = await save("second-token");
  assert.equal(changed.ok, true);
  assert.equal(restarts, 2, "a new relay token restarts the running relay child");
  assert.equal(fs.readFileSync(tokenFile(main.home), "utf8"), "second-token\n");
  assert.equal(JSON.stringify(changed).includes("second-token"), false);
});

test("a failed relay token write cleans its temporary file and leaves the model untouched", async (t) => {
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
  const main = loadMain(t, { fs: failingFs });
  const handlers = register(main);
  const launcher = trustedSender(main);

  const result = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "atomic-token",
  });
  assert.equal(result.ok, false);
  assert.match(result.message, /token/i);
  assert.equal(fs.existsSync(tokenFile(main.home)), false);
  assert.deepEqual(
    fs.readdirSync(tokenDir(main.home)).filter((name) => name.startsWith(".relay-token")),
    [],
    "the temporary token file is removed on failure",
  );
  assert.equal(fs.existsSync(path.join(main.home, "desktop-space.json")), false);
  assert.equal(
    main.logLines.some((line) => line.includes("atomic-token")),
    false,
  );
});

test("the Remote Access view exposes live relay fields only for a running relay child", async (t) => {
  const main = loadMain(t, {
    fetch: async () => new Response("ok", { status: 200 }),
  });
  const handlers = register(main);
  const launcher = trustedSender(main);
  const view = async () => plain(await handlers.get(CHANNELS.remoteAccess)(launcher));

  const initial = await view();
  assert.equal(initial.hasRelayToken, false);
  assert.equal(initial.relayStatus, null);
  assert.equal(initial.relayOrigin, null);
  assert.equal(initial.relayLatencyMs, null);
  assert.equal(initial.relayProbeStatus, null);
  assert.equal(initial.relayProbeReason, null);

  main.context.__model = withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY);
  vm.runInContext("model = __model;", main.context);
  const stopped = await view();
  assert.equal(stopped.enabled, true);
  assert.equal(stopped.mode, "relay");
  assert.equal(stopped.running, false);
  assert.equal(stopped.relayStatus, null);
  assert.equal(stopped.relayProbeStatus, null);

  vm.runInContext("server = {};", main.context);
  main.context.relayReporter?.connected("https://abc.relay.example.com");
  const connected = await view();
  assert.equal(connected.relayStatus, "connected");
  assert.equal(connected.relayOrigin, "https://abc.relay.example.com");
  assert.equal(connected.relayLatencyMs, null);
  assert.equal(connected.relayProbeStatus, "probing");
  assert.equal(connected.relayProbeReason, null);
  await flush();
  await flush();
  const probed = await view();
  assert.equal(probed.relayStatus, "connected");
  assert.ok(Number.isInteger(probed.relayLatencyMs) && probed.relayLatencyMs >= 0);
  assert.equal(probed.relayProbeStatus, "ok");
  assert.equal(probed.relayProbeReason, null);

  // Switching to proxy mode hides relay state even while the same child runs.
  vm.runInContext(
    `model = selection.withRemoteAccess(model, {
      ...model.remoteAccess,
      mode: "proxy",
      externalOrigin: "https://my-pc.tailnet.ts.net",
    });`,
    main.context,
  );
  const proxy = await view();
  assert.equal(proxy.mode, "proxy");
  assert.equal(proxy.running, true);
  assert.equal(proxy.relayStatus, null);
  assert.equal(proxy.relayOrigin, null);
  assert.equal(proxy.relayLatencyMs, null);
  assert.equal(proxy.relayProbeStatus, null);
  assert.equal(proxy.relayProbeReason, null);
});

test("Space remote-access navigation is only for the Local Space's main frame", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const local = spaceSender(main);
  const trusted = trustedSender(main);
  let opened = 0;
  main.context.__opened = () => {
    opened += 1;
  };
  main.context.__windowState = { visible: true, destroyed: false };
  vm.runInContext(
    `
      localOrigin = "http://neha-abc.localhost:7337";
      activeKey = "local";
      rootActive = false;
      mainWindow = {
        isDestroyed: () => __windowState.destroyed,
        isVisible: () => __windowState.visible,
      };
      showRemoteAccessSettings = () => __opened();
    `,
    main.context,
  );

  assert.deepEqual(plain(await handlers.get(CHANNELS.spaceOpenRemoteAccess)(local)), {
    ok: true,
  });
  assert.equal(opened, 1);

  // A Hosted Space page is refused even on its main frame.
  const hostedFrame = {
    url: "https://space.example.com/",
    processId: 43,
    routingId: 11,
    isDestroyed: () => false,
  };
  const hosted = {
    isDestroyed: () => false,
    send: () => {},
    getURL: () => hostedFrame.url,
    mainFrame: hostedFrame,
  };
  main.context.__hosted = hosted;
  vm.runInContext(
    `spaces.set("https://space.example.com", {
      key: "https://space.example.com",
      url: "https://space.example.com/",
      origin: "https://space.example.com",
      online: true,
      view: { webContents: __hosted },
    });`,
    main.context,
  );
  assert.deepEqual(
    plain(
      await handlers.get(CHANNELS.spaceOpenRemoteAccess)({
        sender: hosted,
        senderFrame: hostedFrame,
      }),
    ),
    { ok: false },
  );

  // A subframe of the Local Space, a missing frame, and the trusted launcher
  // are all refused.
  const subframe = {
    url: local.senderFrame.url,
    processId: local.senderFrame.processId,
    routingId: local.senderFrame.routingId + 1,
    isDestroyed: () => false,
  };
  assert.deepEqual(
    plain(
      await handlers.get(CHANNELS.spaceOpenRemoteAccess)({
        sender: local.sender,
        senderFrame: subframe,
      }),
    ),
    { ok: false },
  );
  assert.deepEqual(
    plain(await handlers.get(CHANNELS.spaceOpenRemoteAccess)({ sender: local.sender })),
    { ok: false },
  );
  assert.deepEqual(plain(await handlers.get(CHANNELS.spaceOpenRemoteAccess)(trusted)), {
    ok: false,
  });

  // A visible Local Space main frame that is not the active view, sits behind
  // a deployment root, lives in a hidden or destroyed window, or navigated
  // off its Space origin is refused too.
  const restore = vm.runInContext(
    "({ activeKey: activeKey, rootActive: rootActive })",
    main.context,
  );
  for (const [key, value] of Object.entries({
    activeKey: "https://space.example.com",
    rootActive: true,
  })) {
    main.context[`__${key}`] = value;
    vm.runInContext(`${key} = __${key};`, main.context);
    assert.deepEqual(
      plain(await handlers.get(CHANNELS.spaceOpenRemoteAccess)(local)),
      { ok: false },
      key,
    );
    main.context[`__${key}`] = restore[key];
    vm.runInContext(`${key} = __${key};`, main.context);
  }
  main.context.__windowState.visible = false;
  assert.deepEqual(plain(await handlers.get(CHANNELS.spaceOpenRemoteAccess)(local)), { ok: false });
  main.context.__windowState.visible = true;
  main.context.__windowState.destroyed = true;
  assert.deepEqual(plain(await handlers.get(CHANNELS.spaceOpenRemoteAccess)(local)), { ok: false });
  main.context.__windowState.destroyed = false;
  vm.runInContext("mainWindow = null;", main.context);
  assert.deepEqual(plain(await handlers.get(CHANNELS.spaceOpenRemoteAccess)(local)), { ok: false });
  vm.runInContext(
    `mainWindow = {
      isDestroyed: () => __windowState.destroyed,
      isVisible: () => __windowState.visible,
    };`,
    main.context,
  );
  const navigatedFrame = {
    url: "https://elsewhere.example.com/",
    processId: local.senderFrame.processId,
    routingId: local.senderFrame.routingId,
    isDestroyed: () => false,
  };
  assert.deepEqual(
    plain(
      await handlers.get(CHANNELS.spaceOpenRemoteAccess)({
        sender: local.sender,
        senderFrame: navigatedFrame,
      }),
    ),
    { ok: false },
  );
  assert.equal(opened, 1);
});

test("only the trusted launcher can ask for the pairing dialog", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const trusted = trustedSender(main);
  const local = spaceSender(main);
  let paired = 0;
  main.context.__paired = () => {
    paired += 1;
  };
  main.context.__pairingResult = { ok: true };
  vm.runInContext(
    "connectPhoneFromMenu = async () => { __paired(); return __pairingResult; };",
    main.context,
  );

  assert.deepEqual(plain(await handlers.get(CHANNELS.remoteAccessShowPairing)(trusted)), {
    ok: true,
  });
  assert.equal(paired, 1);
  // The handler passes the shell's own result through: a refusal never turns
  // into a fake success.
  main.context.__pairingResult = { ok: false, message: "The relay is not connected." };
  assert.deepEqual(plain(await handlers.get(CHANNELS.remoteAccessShowPairing)(trusted)), {
    ok: false,
    message: "The relay is not connected.",
  });
  assert.equal(paired, 2);

  assert.deepEqual(plain(await handlers.get(CHANNELS.remoteAccessShowPairing)(local)), {
    ok: false,
  });
  assert.equal(paired, 2);
  assert.deepEqual(
    plain(await handlers.get(CHANNELS.remoteAccessShowPairing)({ sender: trusted.sender })),
    { ok: false },
  );
  const subframe = {
    url: LAUNCHER,
    processId: trusted.senderFrame.processId,
    routingId: trusted.senderFrame.routingId + 1,
    isDestroyed: () => false,
  };
  assert.deepEqual(
    plain(
      await handlers.get(CHANNELS.remoteAccessShowPairing)({
        sender: trusted.sender,
        senderFrame: subframe,
      }),
    ),
    { ok: false },
  );
  assert.equal(paired, 2);
});

test("a model write refusal rolls the relay token back to its previous state", async (t) => {
  let failModelWrite = false;
  const guardedFs = new Proxy(fs, {
    get(target, property) {
      if (property === "renameSync") {
        return (from, to) => {
          if (failModelWrite && String(to).endsWith("desktop-space.json")) {
            throw Object.assign(new Error("model rename failed"), { code: "ENOSPC" });
          }
          return target.renameSync(from, to);
        };
      }
      const value = Reflect.get(target, property, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });

  // A first save with no previous token: a failed model write removes the
  // new token so the config and token stay untouched.
  const fresh = loadMain(t, { fs: guardedFs });
  let handlers = register(fresh);
  const launcher = trustedSender(fresh);
  failModelWrite = true;
  const created = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "uncommitted-token",
  });
  assert.equal(created.ok, false);
  assert.equal(fs.existsSync(tokenFile(fresh.home)), false);
  assert.equal(fs.existsSync(path.join(fresh.home, "desktop-space.json")), false);
  const retryWithoutToken = await handlers.get(CHANNELS.remoteAccessSet)(launcher, RELAY);
  assert.equal(retryWithoutToken.ok, false, "the failed save also kept the model unsaved");
  assert.equal(
    fresh.logLines.some((line) => line.includes("uncommitted-token")),
    false,
  );

  // A token replacement: a failed model write restores the old token.
  failModelWrite = false;
  handlers = register(fresh);
  const first = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "first-token",
  });
  assert.equal(first.ok, true);
  assert.equal(fs.readFileSync(tokenFile(fresh.home), "utf8"), "first-token\n");
  failModelWrite = true;
  const replaced = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "second-token",
  });
  assert.equal(replaced.ok, false);
  assert.equal(
    fs.readFileSync(tokenFile(fresh.home), "utf8"),
    "first-token\n",
    "the previous token is restored",
  );
  assert.equal(
    fresh.logLines.some((line) => line.includes("second-token")),
    false,
  );
});

test("parseRelayToken bounds length and rejects non-ASCII and control characters", (t) => {
  const main = loadMain(t);
  const parse = (value) => {
    main.context.__tokenValue = value;
    return plain(vm.runInContext("parseRelayToken(__tokenValue)", main.context));
  };
  assert.deepEqual(parse("  invite-token-123  "), { ok: true, token: "invite-token-123" });
  assert.equal(parse("a".repeat(512)).ok, true, "512 visible ASCII characters are accepted");
  for (const [value, pattern] of [
    ["a".repeat(513), /512|too long/],
    ["invite\u00e9", /ASCII|control/],
    ["邀请码", /ASCII|control/],
    ["invite\u007ftoken", /ASCII|control/],
    ["invite\u001btoken", /ASCII|control/],
    ["invite token", /spaces/],
    ["   ", /token/],
    ["", /token/],
    [42, /text/],
  ]) {
    const result = parse(value);
    assert.equal(result.ok, false, String(value));
    assert.match(result.message, pattern, String(value));
    assert.equal(
      result.message.includes("a".repeat(8)) || result.message.includes("invite-token"),
      false,
      "a refusal never echoes the token value",
    );
  }
});

test("a legacy userData token migrates into the fenced host path on read", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  const legacy = path.join(main.home, "relay-token");
  const fenced = tokenFile(main.home);
  fs.writeFileSync(legacy, "legacy-token\n", { mode: 0o600 });
  // A pre-existing saved relay URL lets an enable save reuse the migrated
  // token instead of asking for a new one.
  main.context.__model = withRemoteAccess(emptyModel(), { ...RELAY, enabled: false });
  vm.runInContext("model = __model;", main.context);

  const view = plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  assert.equal(view.hasRelayToken, true, "reading the view triggers the migration");
  assert.equal(fs.readFileSync(fenced, "utf8"), "legacy-token\n");
  assert.equal(fs.existsSync(legacy), false, "the old copy is removed after migration");
  if (process.platform !== "win32") {
    assert.equal(fs.statSync(fenced).mode & 0o777, 0o600);
  }
  assert.equal(fs.existsSync(tokenDir(main.home)), true);

  const enabled = await handlers.get(CHANNELS.remoteAccessSet)(launcher, RELAY);
  assert.equal(enabled.ok, true, "the migrated token satisfies enabling");
  assert.equal(enabled.view.hasRelayToken, true);
  assert.equal(fs.readFileSync(fenced, "utf8"), "legacy-token\n");
});

test("a failed legacy migration keeps the old file and reports no token", async (t) => {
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
  const main = loadMain(t, { fs: failingFs });
  const handlers = register(main);
  const launcher = trustedSender(main);
  const legacy = path.join(main.home, "relay-token");
  fs.writeFileSync(legacy, "legacy-token\n", { mode: 0o600 });
  const view = plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  assert.equal(view.hasRelayToken, false, "a failed migration is never a usable token");
  assert.equal(fs.existsSync(legacy), true, "the old file survives the failure");
  assert.equal(fs.existsSync(tokenFile(main.home)), false);
  assert.deepEqual(
    fs.readdirSync(tokenDir(main.home)).filter((name) => name.startsWith(".relay-token")),
    [],
    "the failed attempt leaves no temporary file",
  );
  assert.equal(
    main.logLines.some((line) => line.includes("legacy-token")),
    false,
  );
  const prepared = plain(vm.runInContext("prepareRelayToken()", main.context));
  assert.equal(prepared.ok, false);
  assert.match(prepared.message, /migrated/i);

  const refused = await handlers.get(CHANNELS.remoteAccessSet)(launcher, RELAY);
  assert.equal(refused.ok, false);
  assert.match(refused.message, /token/i);
  assert.equal(fs.existsSync(legacy), true);
});

test("saving a new token replaces a legacy file instead of keeping it", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  const legacy = path.join(main.home, "relay-token");
  fs.writeFileSync(legacy, "old-legacy-token\n", { mode: 0o600 });
  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "fresh-token",
  });
  assert.equal(saved.ok, true);
  assert.equal(fs.readFileSync(tokenFile(main.home), "utf8"), "fresh-token\n");
  assert.equal(fs.existsSync(legacy), false);
  assert.equal(
    main.logLines.some((line) => /old-legacy-token|fresh-token/.test(line)),
    false,
  );
});

test("a relay address change requires a new token and never reuses the old one", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  const token = tokenFile(main.home);
  const first = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "first-token",
  });
  assert.equal(first.ok, true);

  const changed = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayUrl: "https://other.example.com",
  });
  assert.equal(changed.ok, false);
  assert.match(changed.message, /token/i);
  assert.equal(fs.readFileSync(token, "utf8"), "first-token\n");
  assert.equal(
    JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8")).remoteAccess
      .relayUrl,
    RELAY.relayUrl,
    "a refusal does not save the new address",
  );

  const second = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayUrl: "https://other.example.com",
    relayToken: "second-token",
  });
  assert.equal(second.ok, true);
  assert.equal(second.view.relayUrl, "https://other.example.com");
  assert.equal(fs.readFileSync(token, "utf8"), "second-token\n");

  // Editing the saved address while Remote Access is off drops the old token,
  // so enabling the new address later cannot silently reuse it.
  const draft = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    enabled: false,
    relayUrl: "https://third.example.com",
  });
  assert.equal(draft.ok, true);
  assert.equal(draft.view.hasRelayToken, false);
  assert.equal(fs.existsSync(token), false);
  const enable = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    enabled: true,
    relayUrl: "https://third.example.com",
  });
  assert.equal(enable.ok, false);
  assert.match(enable.message, /token/i);
});

test("clearRelayToken is write-only and refuses ambiguous or enabled-token states", async (t) => {
  const main = loadMain(t);
  const handlers = register(main);
  const launcher = trustedSender(main);
  const token = tokenFile(main.home);
  const save = (payload) => handlers.get(CHANNELS.remoteAccessSet)(launcher, payload);
  const first = await save({ ...RELAY, relayToken: "first-token" });
  assert.equal(first.ok, true);

  const enabledClear = await save({ ...RELAY, clearRelayToken: true });
  assert.equal(enabledClear.ok, false, "an enabled relay cannot be left without a token");
  assert.match(enabledClear.message, /token/i);
  assert.equal(fs.readFileSync(token, "utf8"), "first-token\n");

  const both = await save({ ...RELAY, clearRelayToken: true, relayToken: "new-token" });
  assert.equal(both.ok, false);
  assert.match(both.message, /either|both/i);
  assert.equal(fs.readFileSync(token, "utf8"), "first-token\n");

  const cleared = await save({ ...RELAY, enabled: false, clearRelayToken: true });
  assert.equal(cleared.ok, true);
  assert.equal(cleared.view.enabled, false);
  assert.equal(cleared.view.hasRelayToken, false);
  assert.equal(fs.existsSync(token), false);
  assert.equal(JSON.stringify(cleared.view).includes("clearRelayToken"), false);

  // Clearing again is idempotent and reports the same view.
  const again = await save({ ...RELAY, enabled: false, clearRelayToken: true });
  assert.equal(again.ok, true);
  assert.equal(again.view.hasRelayToken, false);
});

test("a failed model write leaves the token in place when clearing", async (t) => {
  let failModelWrite = false;
  const guardedFs = new Proxy(fs, {
    get(target, property) {
      if (property === "renameSync") {
        return (from, to) => {
          if (failModelWrite && String(to).endsWith("desktop-space.json")) {
            throw Object.assign(new Error("model rename failed"), { code: "ENOSPC" });
          }
          return target.renameSync(from, to);
        };
      }
      const value = Reflect.get(target, property, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
  const main = loadMain(t, { fs: guardedFs });
  const handlers = register(main);
  const launcher = trustedSender(main);
  const token = tokenFile(main.home);
  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "kept-token",
  });
  assert.equal(saved.ok, true);
  failModelWrite = true;
  const cleared = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    enabled: false,
    clearRelayToken: true,
  });
  assert.equal(cleared.ok, false);
  assert.equal(fs.readFileSync(token, "utf8"), "kept-token\n", "the token remains on disk");
  const body = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(body.remoteAccess.enabled, true, "the saved model is untouched");
  assert.equal(
    main.logLines.some((line) => line.includes("kept-token")),
    false,
  );
});

test("a token write syncs both the token file and its directory", async (t) => {
  const opened = new Map();
  const synced = [];
  const trackingFs = new Proxy(fs, {
    get(target, property) {
      if (property === "openSync") {
        return (file, flags, mode) => {
          const descriptor = target.openSync(file, flags, mode);
          opened.set(descriptor, String(file));
          return descriptor;
        };
      }
      if (property === "fsyncSync") {
        return (descriptor) => {
          const file = opened.get(descriptor);
          if (file) synced.push(file);
          return target.fsyncSync(descriptor);
        };
      }
      if (property === "closeSync") {
        return (descriptor) => {
          opened.delete(descriptor);
          return target.closeSync(descriptor);
        };
      }
      const value = Reflect.get(target, property, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
  const main = loadMain(t, { fs: trackingFs });
  const handlers = register(main);
  const launcher = trustedSender(main);
  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "sync-token",
  });
  assert.equal(saved.ok, true);
  assert.ok(
    synced.some(
      (file) =>
        path.dirname(file) === tokenDir(main.home) &&
        path.basename(file).startsWith(".relay-token-"),
    ),
    "the token file is synced before its rename",
  );
  if (process.platform !== "win32") {
    assert.ok(synced.includes(tokenDir(main.home)), "the token directory is synced");
  }
});

test("a legacy token whose old copy cannot be removed is not reported as migrated", async (t) => {
  const home = tempHome(t);
  const legacy = path.join(home, "relay-token");
  const fenced = tokenFile(home);
  const state = { fail: true };
  const main = loadMain(t, { home, fs: guardedLegacyRemoval(legacy, state) });
  const handlers = register(main);
  const launcher = trustedSender(main);
  fs.writeFileSync(legacy, "legacy-invite-token\n", { mode: 0o600 });

  const view = plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  assert.equal(view.hasRelayToken, false, "a half-migrated token is never usable");
  assert.equal(fs.existsSync(legacy), true, "the old copy is kept");
  assert.equal(
    fs.readFileSync(fenced, "utf8"),
    "legacy-invite-token\n",
    "the fenced copy is kept so the token is not lost",
  );
  assert.equal(
    main.logLines.some((line) => line.includes("legacy-invite-token")),
    false,
  );

  // A relay start refuses with the migration problem instead of claiming success.
  const prepared = plain(vm.runInContext("prepareRelayToken()", main.context));
  assert.equal(prepared.ok, false);
  assert.match(prepared.message, /legacy|old location/i);

  // Once the permission allows removing the old copy, the next read finishes
  // the migration and reports the token as usable.
  state.fail = false;
  const retried = plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  assert.equal(retried.hasRelayToken, true);
  assert.equal(fs.existsSync(legacy), false);
  assert.equal(fs.readFileSync(fenced, "utf8"), "legacy-invite-token\n");
});

test("a token save warns while the legacy copy cannot be removed and succeeds on retry", async (t) => {
  const home = tempHome(t);
  const legacy = path.join(home, "relay-token");
  const state = { fail: true };
  const main = loadMain(t, { home, fs: guardedLegacyRemoval(legacy, state) });
  const handlers = register(main);
  const launcher = trustedSender(main);
  fs.writeFileSync(legacy, "old-legacy-token\n", { mode: 0o600 });

  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "new-token",
  });
  assert.equal(saved.ok, true);
  assert.match(saved.warning, /legacy|old location/i);
  assert.equal(
    saved.view.hasRelayToken,
    false,
    "the token is not usable while the old copy remains",
  );
  assert.equal(fs.readFileSync(tokenFile(home), "utf8"), "new-token\n");
  assert.equal(fs.existsSync(legacy), true, "the old copy stays until it can be removed");
  assert.equal(JSON.stringify(saved).includes("new-token"), false, "the token never echoes");

  // Retrying the same save while the old copy is still locked refuses with the
  // migration problem instead of claiming the saved token works.
  const stillLocked = await handlers.get(CHANNELS.remoteAccessSet)(launcher, RELAY);
  assert.equal(stillLocked.ok, false);
  assert.match(stillLocked.message, /legacy|old location/i);
  assert.equal(fs.readFileSync(tokenFile(home), "utf8"), "new-token\n");
  assert.equal(fs.existsSync(legacy), true);

  state.fail = false;
  const fixed = await handlers.get(CHANNELS.remoteAccessSet)(launcher, RELAY);
  assert.equal(fixed.ok, true);
  assert.equal(fixed.warning, undefined);
  assert.equal(fixed.view.hasRelayToken, true);
  assert.equal(fs.existsSync(legacy), false);
  assert.equal(fs.readFileSync(tokenFile(home), "utf8"), "new-token\n");
});

test("an unreadable fenced token keeps the usable legacy copy until it can migrate", async (t) => {
  const home = tempHome(t);
  const legacy = path.join(home, "relay-token");
  const fenced = tokenFile(home);
  const main = loadMain(t, { home });
  const handlers = register(main);
  const launcher = trustedSender(main);
  fs.mkdirSync(fenced, { recursive: true });
  fs.writeFileSync(legacy, "legacy-invite-token\n", { mode: 0o600 });

  const view = plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  assert.equal(view.hasRelayToken, false, "the damaged fenced copy is not usable");
  assert.equal(fs.existsSync(legacy), true, "the legacy copy is the last usable token");
  const prepared = plain(vm.runInContext("prepareRelayToken()", main.context));
  assert.equal(prepared.ok, false);
  assert.match(prepared.message, /could not be read/i);

  // Once the fenced path can hold a file again, the next read migrates the
  // legacy copy and the token becomes usable.
  fs.rmSync(fenced, { recursive: true, force: true });
  const retried = plain(await handlers.get(CHANNELS.remoteAccess)(launcher));
  assert.equal(retried.hasRelayToken, true);
  assert.equal(fs.existsSync(legacy), false);
  assert.equal(fs.readFileSync(fenced, "utf8"), "legacy-invite-token\n");
});

test("a failed legacy removal refuses to clear the token and keeps the saved state", async (t) => {
  const home = tempHome(t);
  const legacy = path.join(home, "relay-token");
  const state = { fail: false };
  const main = loadMain(t, { home, fs: guardedLegacyRemoval(legacy, state) });
  const handlers = register(main);
  const launcher = trustedSender(main);
  const saved = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    relayToken: "kept-token",
  });
  assert.equal(saved.ok, true);
  fs.writeFileSync(legacy, "legacy-old-token\n", { mode: 0o600 });
  state.fail = true;

  const refused = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    enabled: false,
    clearRelayToken: true,
  });
  assert.equal(refused.ok, false);
  assert.match(refused.message, /legacy|old location/i);
  assert.equal(
    JSON.parse(fs.readFileSync(path.join(home, "desktop-space.json"), "utf8")).remoteAccess.enabled,
    true,
    "the saved model is restored",
  );
  assert.equal(fs.readFileSync(tokenFile(home), "utf8"), "kept-token\n");
  assert.equal(fs.existsSync(legacy), true);

  state.fail = false;
  const cleared = await handlers.get(CHANNELS.remoteAccessSet)(launcher, {
    ...RELAY,
    enabled: false,
    clearRelayToken: true,
  });
  assert.equal(cleared.ok, true);
  assert.equal(cleared.view.enabled, false);
  assert.equal(cleared.view.hasRelayToken, false);
  assert.equal(fs.existsSync(tokenFile(home)), false);
  assert.equal(fs.existsSync(legacy), false);
});
