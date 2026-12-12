// The trusted Remote Access IPC surface and the Space-page boundary.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { emptyRemoteAccess } = require("../src/selection");
const { loadMain } = require("./support/main-harness");

const LAUNCHER = "neha://ui/desktop.html?remote-access=1";
const ENABLED = {
  enabled: true,
  externalOrigin: "https://my-pc.tailnet.ts.net",
  port: 7443,
  preventSleep: true,
  trustedProxies: "127.0.0.1,::1",
};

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
  assert.deepEqual(
    await handlers.get(CHANNELS.remoteAccessTest)(space, ENABLED.externalOrigin),
    { ok: false, reason: "invalid" },
  );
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
  // the window closes by default; Linux and Windows quit with the window.
  assert.deepEqual(plain(await handlers.get(CHANNELS.remoteAccess)(trusted)), {
    ...emptyRemoteAccess(),
    localOrigin: null,
    running: false,
    quitOnClose: main.context.process.platform !== "darwin",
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
  assert.deepEqual(plain(saved.view), {
    ...ENABLED,
    localOrigin: null,
    running: false,
    quitOnClose: main.context.process.platform !== "darwin",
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

  assert.deepEqual(
    await handlers.get(CHANNELS.remoteAccessTest)(launcher, "https://localhost"),
    { ok: false, reason: "invalid" },
  );
  // An emptied field is invalid; it must not silently probe the erased address.
  assert.deepEqual(
    await handlers.get(CHANNELS.remoteAccessTest)(launcher, ""),
    { ok: false, reason: "invalid" },
  );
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

    for (const other of ["win32", "linux"]) {
      main.context.process.platform = other;
      vm.runInContext("model = selection.setQuitOnClose(model, false);", main.context);
      assert.equal((await view()).quitOnClose, true, `${other} always quits with the window`);
    }
  } finally {
    main.context.process.platform = platform;
  }
});
