// The menu, tray, Connect-phone, and sleep-prevention wires the trusted shell
// assembles around Remote Access.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { emptyModel, withLocal, withRemoteAccess } = require("../src/selection");
const { loadMain } = require("./support/main-harness");

const ENABLED = {
  enabled: true,
  externalOrigin: "https://my-pc.tailnet.ts.net",
  port: 7443,
  preventSleep: true,
  trustedProxies: "127.0.0.1,::1",
};

function setModel(main, model) {
  main.context.__model = model;
  vm.runInContext("model = __model;", main.context);
}

function remoteAccessMenu(main) {
  vm.runInContext("installMenu()", main.context);
  const find = (items) => {
    for (const item of items) {
      if (item.label === "Remote Access") return item;
      if (Array.isArray(item.submenu)) {
        const nested = find(item.submenu);
        if (nested) return nested;
      }
    }
    return null;
  };
  return find(main.menu());
}

test("the menu labels Remote Access from the saved settings", (t) => {
  const main = loadMain(t);
  assert.deepEqual(
    remoteAccessMenu(main).submenu.map((item) => [item.label, item.enabled]),
    [
      ["Remote access: Off", false],
      ["Remote access settings…", undefined],
      ["Connect phone…", false],
      ["Turn off Remote Access", false],
    ],
  );

  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  assert.deepEqual(
    remoteAccessMenu(main).submenu.map((item) => [item.label, item.enabled]),
    [
      ["Remote access: On (127.0.0.1:7443)", false],
      ["Remote access settings…", undefined],
      ["Connect phone…", true],
      ["Turn off Remote Access", true],
    ],
  );
});

test("the menu's Turn off Remote Access persists, restarts, and updates the menu", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  let restarts = 0;
  main.context.__restart = () => {
    restarts += 1;
  };
  vm.runInContext("restartLocalSpace = async () => { __restart(); return true; };", main.context);

  const result = await vm.runInContext("turnOffRemoteAccess()", main.context);
  assert.equal(JSON.parse(JSON.stringify(result)).ok, true);
  assert.equal(restarts, 1);
  const body = JSON.parse(
    fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"),
  );
  assert.equal(body.remoteAccess.enabled, false);
  assert.equal(body.remoteAccess.externalOrigin, ENABLED.externalOrigin);
  assert.equal(remoteAccessMenu(main).submenu[0].label, "Remote access: Off");

  // Turning off again changes nothing and does not restart the Space.
  await vm.runInContext("turnOffRemoteAccess()", main.context);
  assert.equal(restarts, 1);
});

test("Connect phone asks an open page and loads the fragment on a first load", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  const sent = [];
  const opened = [];
  main.context.__sent = sent;
  main.context.__opened = opened;
  vm.runInContext(
    `
      showMainWindow = () => {};
      server = {};
      localUrl = "http://neha-abc.localhost:7443/";
      const page = {
        isDestroyed: () => false,
        send: (...args) => __sent.push(args),
        loadURL: async () => {},
        getURL: () => localUrl,
      };
      spaces.set("local", {
        key: "local",
        url: localUrl,
        origin: "http://neha-abc.localhost:7443",
        online: true,
        view: { webContents: page },
      });
      showSpace = async (...args) => { __opened.push(args); };
    `,
    main.context,
  );
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.deepEqual(JSON.parse(JSON.stringify(sent)), [[CHANNELS.spaceOpenPhoneConnect]]);
  assert.deepEqual(JSON.parse(JSON.stringify(opened)), [["local"]], "an open page is focused only");
  opened.length = 0;

  // A page that is not loaded is opened with the fragment on its first load;
  // a second navigation after the fact would be same-document and the client
  // would never see it at mount.
  vm.runInContext(
    `
      spaces.get("local").online = false;
      showSpace = async (key, handoff, fromRoot, options) => {
        __opened.push([key, handoff, fromRoot, options]);
      };
    `,
    main.context,
  );
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.deepEqual(JSON.parse(JSON.stringify(opened)), [
    ["local", null, false, { fragment: "connect-phone" }],
  ]);
  assert.equal(JSON.parse(JSON.stringify(sent)).length, 1, "the event is for an open page only");
});

test("sleep prevention follows the three Remote Access rules and releases on quit", (t) => {
  const calls = [];
  const powerSaveBlocker = {
    start(type) {
      calls.push(["start", type]);
      return 3;
    },
    isStarted(id) {
      return id === 3;
    },
    stop(id) {
      calls.push(["stop", id]);
    },
  };
  const main = loadMain(t, { powerSaveBlocker });
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  vm.runInContext("server = {}; updateSleepPrevention();", main.context);
  assert.deepEqual(calls, [["start", "prevent-app-suspension"]]);

  vm.runInContext("server = undefined; updateSleepPrevention();", main.context);
  assert.deepEqual(calls, [["start", "prevent-app-suspension"], ["stop", 3]]);

  // Quitting releases even if a Space start is still recorded as running.
  vm.runInContext("server = {}; updateSleepPrevention();", main.context);
  main.handlers.get("will-quit")();
  assert.deepEqual(calls.at(-1), ["stop", 3]);
  assert.equal(vm.runInContext("sleepBlocker.active()", main.context), false);
});

test("Remote access settings… focuses the trusted launcher at the section query", (t) => {
  const main = loadMain(t);
  const loads = [];
  const titles = [];
  main.context.__loads = loads;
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
      launcherView = {
        setBounds: () => {},
        webContents: {
          isDestroyed: () => false,
          loadURL: async (url) => __loads.push(url),
        },
      };
    `,
    main.context,
  );
  const item = remoteAccessMenu(main).submenu[1];
  item.click();
  assert.deepEqual(loads, ["neha://ui/desktop.html?remote-access=1"]);
  assert.equal(vm.runInContext("activeKey", main.context), "launcher");
  assert.equal(vm.runInContext("rootActive", main.context), false);
  assert.deepEqual(titles, ["Neha"]);
});

test("a failed apply keeps the settings and reports a warning with a stopped view", async (t) => {
  const main = loadMain(t);
  setModel(main, emptyModel());
  vm.runInContext(
    `
      server = {};
      restartLocalSpace = async () => {
        server = undefined;
        throw new Error("the Space could not listen on port 7443");
      };
    `,
    main.context,
  );
  main.context.__enabled = ENABLED;
  const result = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(result.ok, true);
  assert.equal(result.view.enabled, true);
  assert.equal(result.view.running, false);
  assert.match(result.warning, /could not listen/);
  const body = JSON.parse(
    fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"),
  );
  assert.equal(body.remoteAccess.enabled, true, "the settings are still saved");

  // The action-taken port class names the port in the warning the page shows.
  vm.runInContext(
    `
      server = {};
      restartLocalSpace = async () => {
        server = undefined;
        const error = new Error("port taken");
        error.portConflict = true;
        throw error;
      };
    `,
    main.context,
  );
  main.context.__enabled = { ...ENABLED, port: 7555 };
  const conflict = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.match(conflict.warning, /7555/);
  assert.match(conflict.warning, /already in use/);
});

test("re-saving an enabled setting whose Space stopped retries the start", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  let ensured = 0;
  let restarted = 0;
  main.context.__ensured = () => {
    ensured += 1;
  };
  main.context.__restarted = () => {
    restarted += 1;
  };
  vm.runInContext(
    `
      server = undefined;
      ensureLocalSpace = async () => {
        __ensured();
        server = {};
        localUrl = "http://neha-abc.localhost:7443/";
        localOrigin = "http://neha-abc.localhost:7443";
        localListening = "http://127.0.0.1:7443";
        return localUrl;
      };
      restartLocalSpace = async () => { __restarted(); return true; };
    `,
    main.context,
  );
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  main.context.__enabled = ENABLED;
  const result = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(ensured, 1, "an unchanged enabled save starts the stopped Space");
  assert.equal(restarted, 0);
  assert.equal(result.ok, true);
  assert.equal(result.view.running, true);
  assert.equal(result.warning, undefined);

  // Once it runs, the same save is a no-op again.
  const again = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(ensured, 1);
  assert.equal(again.view.running, true);
});

test("a menu disable queued behind a save leaves one owned child and a consistent menu", async (t) => {
  const main = loadMain(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  const events = [];
  let nextId = 0;
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  main.context.__events = events;
  main.context.__nextId = () => {
    nextId += 1;
    return nextId;
  };
  main.context.__gate = () => gate;
  main.context.__enabled = ENABLED;
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      server = { id: 0 };
      localComputerWanted = () => false;
      stopSpace = async () => {
        __events.push(["stop", server ? server.id : null]);
        server = undefined;
      };
      ensureLocalSpace = async () => {
        const id = __nextId();
        __events.push(["start", id]);
        server = { id };
        localUrl = "http://neha-abc.localhost:" + (7400 + id) + "/";
        localOrigin = "http://neha-abc.localhost:" + (7400 + id);
        localListening = "http://127.0.0.1:" + (7400 + id);
        if (id === 1) await __gate();
        return localUrl;
      };
    `,
    main.context,
  );

  const save = vm.runInContext("setRemoteAccess(__enabled)", main.context);
  const until = async (check) => {
    for (let attempt = 0; attempt < 200; attempt += 1) {
      if (check()) return;
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    throw new Error("the save never reached its start");
  };
  await until(() => events.some((event) => event[0] === "start" && event[1] === 1));

  const off = vm.runInContext("turnOffRemoteAccess()", main.context);
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(
    JSON.parse(JSON.stringify(events)),
    [["stop", 0], ["start", 1]],
    "the queued disable waits for the save",
  );

  release();
  const [saved, turned] = await Promise.all([save, off]);
  assert.equal(JSON.parse(JSON.stringify(saved)).ok, true);
  assert.equal(JSON.parse(JSON.stringify(turned)).ok, true);
  assert.deepEqual(JSON.parse(JSON.stringify(events)), [
    ["stop", 0],
    ["start", 1],
    ["stop", 1],
    ["start", 2],
  ]);
  assert.equal(vm.runInContext("server.id", main.context), 2, "exactly the last child is owned");
  const model = JSON.parse(
    fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"),
  );
  assert.equal(model.remoteAccess.enabled, false);
  const view = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view.enabled, false);
  assert.equal(view.running, true);
  assert.equal(remoteAccessMenu(main).submenu[0].label, "Remote access: Off");
});

test("a structurally invalid proxy list is refused before any restart", async (t) => {
  const main = loadMain(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let restarts = 0;
  main.context.__restart = () => {
    restarts += 1;
  };
  vm.runInContext(
    `
      server = {};
      restartLocalSpace = async () => { __restart(); return true; };
    `,
    main.context,
  );
  for (const trustedProxies of ["127.0.0.1/99", "1.2.3.4/", "a,,b"]) {
    main.context.__enabled = { ...ENABLED, trustedProxies };
    const result = JSON.parse(
      JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
    );
    assert.equal(result.ok, false, trustedProxies);
    assert.match(result.message, /trusted proxies/, trustedProxies);
    assert.equal(vm.runInContext("server === undefined", main.context), false);
  }
  assert.equal(restarts, 0, "a refused save never stops the working Space");
  assert.equal(
    fs.existsSync(path.join(main.home, "desktop-space.json")),
    false,
    "a refused save writes nothing",
  );
});

test("the Windows status item uses the development .ico and mirrors Remote Access", (t) => {
  const trays = [];
  class RecordingTray {
    constructor(icon) {
      this.icon = icon;
      this.handlers = {};
      trays.push(this);
    }
    setToolTip(value) {
      this.tooltip = value;
    }
    setContextMenu(value) {
      this.menu = value;
    }
    on(name, listener) {
      this.handlers[name] = listener;
    }
    destroy() {}
  }
  const main = loadMain(t, { Tray: RecordingTray });
  const platform = main.context.process.platform;
  main.context.process.platform = "win32";
  let shown = 0;
  main.context.__shown = () => {
    shown += 1;
  };
  try {
    setModel(main, withRemoteAccess(emptyModel(), ENABLED));
    vm.runInContext("showMainWindow = () => __shown(); installTray(); installMenu();", main.context);
  } finally {
    main.context.process.platform = platform;
  }
  assert.equal(trays.length, 1);
  assert.ok(
    trays[0].icon.endsWith(path.join("apps", "desktop", "build", "icon.ico")),
    trays[0].icon,
  );
  const labels = trays[0].menu.map((item) => item.label ?? item.type);
  assert.ok(labels.includes("Remote access: On (127.0.0.1:7443)"));
  const start = labels.findIndex((label) => label.startsWith("Remote access:"));
  assert.equal(trays[0].menu[start + 2].enabled, true);
  assert.equal(typeof trays[0].handlers.click, "function");
  trays[0].handlers.click();
  assert.equal(shown, 1);
});

test("Connect phone works after first-run setup finishes in the same process", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  const sent = [];
  main.context.__sent = sent;
  // The cached startup URL keeps the one-time /setup fragment; the live page
  // has already moved on to `/` after the client finished setup.
  main.context.__liveUrl = "http://neha-abc.localhost:7443/";
  vm.runInContext(
    `
      showMainWindow = () => {};
      server = {};
      localUrl = "http://neha-abc.localhost:7443/setup#secret";
      localOrigin = "http://neha-abc.localhost:7443";
      const page = {
        isDestroyed: () => false,
        send: (...args) => __sent.push(args),
        getURL: () => __liveUrl,
        loadURL: async () => {},
      };
      spaces.set("local", {
        key: "local",
        url: "http://neha-abc.localhost:7443/setup#secret",
        origin: "http://neha-abc.localhost:7443",
        online: true,
        waiting: 0,
        lastUsed: 0,
        view: { webContents: page },
      });
      showSpace = async () => {};
    `,
    main.context,
  );
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.deepEqual(
    JSON.parse(JSON.stringify(sent)),
    [[CHANNELS.spaceOpenPhoneConnect]],
    "a completed setup page receives the event even though the cached URL still says setup",
  );

  // A page that is still on /setup keeps the bootstrap screen instead.
  main.context.__liveUrl = "http://neha-abc.localhost:7443/setup#secret";
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.equal(JSON.parse(JSON.stringify(sent)).length, 1);
});
