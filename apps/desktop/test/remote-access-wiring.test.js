// The menu, tray, Connect-phone, and sleep-prevention wires the trusted shell
// assembles around Remote Access.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const { CHANNELS } = require("../src/ipc-channels");
const { emptyModel, emptyRemoteAccess, withLocal, withRemoteAccess } = require("../src/selection");
const { fakePid, flush, loadMain: loadMainHarness } = require("./support/main-harness");

// Synthetic Space pids used by the fake children below. The harness keeps a
// kill aimed at these numbers from reaching a real process on the runner.
for (const pid of [1, 2]) fakePid(pid);

function loadMain(t, options) {
  const main = loadMainHarness(t, options);
  // These tests wire the menu, tray, and Remote Access. Opening the Local Space
  // now always resumes its Computer watcher; stub it so its login poll does not
  // outlive the test.
  vm.runInContext("resumeLocalComputer = () => {};", main.context);
  return main;
}

const ENABLED = {
  enabled: true,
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

function setModel(main, model) {
  main.context.__model = model;
  vm.runInContext("model = __model;", main.context);
}

/** A fake Tray that records the menus the shell installs. */
function recordingTray() {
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
  return { trays, Tray: RecordingTray };
}

function findRemoteAccessMenu(main) {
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

function remoteAccessMenu(main) {
  vm.runInContext("installMenu()", main.context);
  return findRemoteAccessMenu(main);
}

test("the menu labels Remote Access from the saved settings", (t) => {
  const main = loadMain(t);
  assert.deepEqual(
    remoteAccessMenu(main).submenu.map((item) => [item.label ?? item.type, item.enabled]),
    [
      ["Remote Access: Off", false],
      ["Remote Access Settings…", undefined],
    ],
  );

  // Remote Access may be saved before a Local Space exists; Connect Phone has
  // no Space to open yet and is omitted.
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  assert.deepEqual(
    remoteAccessMenu(main).submenu.map((item) => [item.label ?? item.type, item.enabled]),
    [
      ["Remote Access: On (127.0.0.1:7443)", false],
      ["Remote Access Settings…", undefined],
      ["separator", undefined],
      ["Turn Off Remote Access", undefined],
    ],
  );

  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  assert.deepEqual(
    remoteAccessMenu(main).submenu.map((item) => [item.label ?? item.type, item.enabled]),
    [
      ["Remote Access: On (127.0.0.1:7443)", false],
      ["Connect Phone…", undefined],
      ["Remote Access Settings…", undefined],
      ["separator", undefined],
      ["Turn Off Remote Access", undefined],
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
  const body = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(body.remoteAccess.enabled, false);
  assert.equal(body.remoteAccess.externalOrigin, ENABLED.externalOrigin);
  assert.equal(remoteAccessMenu(main).submenu[0].label, "Remote Access: Off");

  // Turning off again changes nothing and does not restart the Space.
  await vm.runInContext("turnOffRemoteAccess()", main.context);
  assert.equal(restarts, 1);
});

test("Connect phone asks an open page and loads the fragment on a first load", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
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

  // A page that disappears while the shell focuses it is not assumed open.
  vm.runInContext(
    `
      server = {};
      localUrl = "http://neha-abc.localhost:7443/";
      spaces.set("local", {
        key: "local",
        url: localUrl,
        origin: "http://neha-abc.localhost:7443",
        online: true,
        view: {
          webContents: {
            isDestroyed: () => false,
            send: () => {},
            getURL: () => localUrl,
          },
        },
      });
      showSpace = async () => {
        spaces.get("local").view = { webContents: { isDestroyed: () => true, send: () => {} } };
      };
    `,
    main.context,
  );
  assert.deepEqual(
    JSON.parse(JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context))),
    {
      ok: false,
      code: "pairing.local_unavailable",
      message: "The Local Space page is not available.",
    },
  );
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
  assert.deepEqual(calls, [
    ["start", "prevent-app-suspension"],
    ["stop", 3],
  ]);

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

test("Remote Access settings remembers the Space it was opened from", async (t) => {
  const main = loadMain(t);
  const loads = [];
  main.context.__loads = loads;
  const spaceView = {
    setBounds: () => {},
    webContents: {
      isDestroyed: () => false,
      getURL: () => "http://neha-abc.localhost:7337/",
      focus: () => {},
      send: () => {},
    },
  };
  const rootView = {
    setBounds: () => {},
    webContents: {
      isDestroyed: () => false,
      getURL: () => "https://example.com/",
      focus: () => {},
      loadURL: async () => {},
    },
  };
  main.context.__spaceView = spaceView;
  main.context.__rootView = rootView;
  vm.runInContext(
    `
      mainWindow = {
        isDestroyed: () => false,
        isMinimized: () => false,
        show: () => {},
        focus: () => {},
        setTitle: () => {},
        contentView: { addChildView: () => {}, removeChildView: () => {} },
        getContentSize: () => [1200, 800],
      };
      launcherView = {
        setBounds: () => {},
        webContents: {
          isDestroyed: () => false,
          focus: () => {},
          loadURL: async (url) => __loads.push(url),
        },
      };
      spaces.set("local", {
        key: "local",
        url: "http://neha-abc.localhost:7337/",
        origin: "http://neha-abc.localhost:7337",
        online: true,
        waiting: 0,
        view: __spaceView,
      });
      installMenu = () => {};
      applyWindowTitle = () => {};
      maybeCapture = () => {};
      pushAttention = () => {};
      evictBeyondCap = () => {};
      writeModel = (next) => next;
      ensureLocalSpace = async () => "http://neha-abc.localhost:7337/";
    `,
    main.context,
  );

  // Opening from a Space names it in the launcher address.
  vm.runInContext(
    `activeKey = "local"; rootActive = false; showRemoteAccessSettings();`,
    main.context,
  );
  assert.deepEqual(loads, ["neha://ui/desktop.html?remote-access=1&return=local"]);
  assert.equal(vm.runInContext("activeKey", main.context), "launcher");

  // Showing a Space keeps the existing Space-switch behavior.
  await vm.runInContext('showSpace("local")', main.context);
  assert.equal(vm.runInContext("activeKey", main.context), "local");

  // Opening from the launcher itself carries no return Space.
  vm.runInContext("showLauncher();", main.context);
  assert.equal(loads.at(-1), "neha://ui/desktop.html");
  vm.runInContext("showRemoteAccessSettings();", main.context);
  assert.equal(loads.at(-1), "neha://ui/desktop.html?remote-access=1");

  // Opening a root view works and is never captured as a return Space.
  vm.runInContext(`rootView = __rootView; rootOrigin = "https://example.com";`, main.context);
  await vm.runInContext('openRoot("https://example.com/")', main.context);
  assert.equal(vm.runInContext("activeKey", main.context), null);
  assert.equal(vm.runInContext("rootActive", main.context), true);

  // An active root view is never captured as the return Space.
  vm.runInContext(
    `activeKey = "local"; rootActive = true; showRemoteAccessSettings();`,
    main.context,
  );
  assert.equal(loads.at(-1), "neha://ui/desktop.html?remote-access=1");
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
  assert.equal(result.warningCode, "remote_access.start_warning_failed");
  assert.equal("warningParams" in result, false);
  const body = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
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
  assert.equal(conflict.warningCode, "remote_access.start_warning_port_in_use");
  assert.deepEqual(conflict.warningParams, { port: 7555 });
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
    [
      ["stop", 0],
      ["start", 1],
    ],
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
  const model = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(model.remoteAccess.enabled, false);
  const view = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessView()", main.context)));
  assert.equal(view.enabled, false);
  assert.equal(view.running, true);
  assert.equal(remoteAccessMenu(main).submenu[0].label, "Remote Access: Off");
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
    assert.equal(result.code, "remote_access.trusted_proxies_invalid", trustedProxies);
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
    setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
    vm.runInContext(
      "showMainWindow = () => __shown(); installTray(); installMenu();",
      main.context,
    );
  } finally {
    main.context.process.platform = platform;
  }
  assert.equal(trays.length, 1);
  assert.ok(
    trays[0].icon.endsWith(path.join("apps", "desktop", "build", "icon.ico")),
    trays[0].icon,
  );
  const remote = trays[0].menu.find((item) => item.label === "Remote Access: On (127.0.0.1:7443)");
  assert.ok(remote);
  assert.deepEqual(
    remote.submenu.map((item) => item.label ?? item.type),
    ["Connect Phone…", "Remote Access Settings…", "separator", "Turn Off Remote Access"],
  );
  assert.equal(typeof trays[0].handlers.click, "function");
  trays[0].handlers.click();
  assert.equal(shown, 1);
});

test("setLocale IPC persists the user locale, refreshes the tray and menu, and forwards it to the launcher", async (t) => {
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
  const loads = [];
  const spaceFrame = {
    url: "http://neha-abc.localhost:7337/",
    processId: 21,
    routingId: 3,
    isDestroyed: () => false,
  };
  const rootFrame = {
    url: "https://example.com/",
    processId: 22,
    routingId: 4,
    isDestroyed: () => false,
  };
  const spaceSender = { isDestroyed: () => false, mainFrame: spaceFrame };
  const rootSender = { isDestroyed: () => false, mainFrame: rootFrame };
  const unknownSender = { isDestroyed: () => false };
  main.context.__loads = loads;
  main.context.__spaceSender = spaceSender;
  main.context.__rootSender = rootSender;
  const platform = main.context.process.platform;
  main.context.process.platform = "win32";
  try {
    setModel(main, withLocal(emptyModel(), { localComputer: false }));
    vm.runInContext(
      `
        registerIpc();
        spaces.set("local", { key: "local", view: { webContents: __spaceSender }, waiting: 0, online: true });
        rootView = { webContents: __rootSender };
        mainWindow = {
          isDestroyed: () => false,
          isMinimized: () => false,
          show: () => {},
          focus: () => {},
          setTitle: () => {},
          contentView: { addChildView: () => {}, removeChildView: () => {} },
          getContentSize: () => [1200, 800],
        };
        launcherView = {
          setBounds: () => {},
          webContents: {
            isDestroyed: () => false,
            send: () => {},
            loadURL: async (url) => __loads.push(url),
          },
        };
        installTray();
        installMenu();
      `,
      main.context,
    );

    const handler = main.ipc.get(CHANNELS.setLocale);
    assert.ok(handler);

    // Reject root views, unknown senders, and non-allowlisted locales.
    assert.deepEqual(
      JSON.parse(JSON.stringify(handler({ sender: rootSender, senderFrame: rootFrame }, "zh-CN"))),
      { ok: false },
    );
    assert.deepEqual(JSON.parse(JSON.stringify(handler({ sender: unknownSender }, "zh-CN"))), {
      ok: false,
    });
    assert.deepEqual(
      JSON.parse(
        JSON.stringify(handler({ sender: spaceSender, senderFrame: spaceFrame }, "fr-FR")),
      ),
      { ok: false },
    );

    // Explicit switch to zh-CN persists and refreshes tray + menu immediately.
    assert.deepEqual(
      JSON.parse(
        JSON.stringify(handler({ sender: spaceSender, senderFrame: spaceFrame }, "zh-CN")),
      ),
      { ok: true, locale: "zh-CN" },
    );
    const saved = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
    assert.equal(saved.locale, "zh-CN");
    assert.equal(trays[0].tooltip, "Neha — 本地电脑：离线");
    assert.deepEqual(
      trays[0].menu.map((item) => item.label ?? item.type),
      [
        "打开 Neha",
        "随手问…",
        "在桌面显示悬浮球",
        "separator",
        "本地电脑：离线",
        "在浏览器中打开",
        "远程访问：未开启",
        "separator",
        "关闭窗口时退出",
        "separator",
        "退出 Neha",
      ],
    );

    // Initial bootstrap sync from another origin must not overwrite an explicit saved choice.
    assert.deepEqual(
      JSON.parse(
        JSON.stringify(
          handler({ sender: spaceSender, senderFrame: spaceFrame }, "en-US", { initial: true }),
        ),
      ),
      { ok: true, locale: "zh-CN" },
    );
    assert.equal(trays[0].menu[0].label, "打开 Neha");

    // Opening Remote Access settings forwards the saved locale to the launcher.
    vm.runInContext("showRemoteAccessSettings();", main.context);
    assert.deepEqual(loads, ["neha://ui/desktop.html?remote-access=1&locale=zh-CN"]);
  } finally {
    main.context.process.platform = platform;
  }
});

test("cold start without a saved locale falls back to app.getLocale()", (t) => {
  const trays = [];
  class RecordingTray {
    constructor() {
      trays.push(this);
    }
    setToolTip(value) {
      this.tooltip = value;
    }
    setContextMenu(value) {
      this.menu = value;
    }
    on() {}
    destroy() {}
  }
  const main = loadMain(t, { Tray: RecordingTray });
  const platform = main.context.process.platform;
  main.context.process.platform = "win32";
  try {
    setModel(main, withLocal(emptyModel(), { localComputer: false }));
    vm.runInContext(
      `
        app.getPreferredSystemLanguages = () => {
          throw new Error("unsupported");
        };
        app.getLocale = () => "zh-Hans-CN";
        installTray();
        installMenu();
      `,
      main.context,
    );
    assert.equal(trays[0].tooltip, "Neha — 本地电脑：离线");
    assert.equal(trays[0].menu[0].label, "打开 Neha");
  } finally {
    main.context.process.platform = platform;
  }
});

test("Connect phone works after first-run setup finishes in the same process", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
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

test("a failed rebind is recovered by saving a free port", async (t) => {
  const main = loadMain(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let attempts = 0;
  main.context.__attempts = () => attempts;
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      server = { pid: 1 };
      activeKey = null;
      stopSpace = async () => { server = undefined; };
      startSpace = async () => {
        const attempt = __attempts();
        if (attempt === 1) {
          const error = new Error("bind failed");
          error.portConflict = true;
          throw error;
        }
        server = { pid: 2 };
        return { child: server, listening: "http://127.0.0.1:7555", setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-abc.localhost:7555";
    `,
    main.context,
  );
  main.context.__attempts = () => {
    attempts += 1;
    return attempts;
  };
  main.context.__enabled = { ...ENABLED, port: 7443 };
  const failed = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(failed.ok, true);
  assert.match(failed.warning, /7443|already in use/);
  assert.equal(failed.warningCode, "remote_access.start_warning_port_in_use");
  assert.deepEqual(failed.warningParams, { port: 7443 });
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(vm.runInContext("localSpaceNeedsStart", main.context), true);

  // A different, free port is not a retry of the same draft, but the shell
  // still owes the User the Local Space it stopped.
  main.context.__enabled = { ...ENABLED, port: 7555 };
  const saved = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(saved.ok, true);
  assert.equal(saved.warning, undefined);
  assert.equal(saved.warningCode, undefined);
  assert.equal(saved.view.running, true);
  assert.equal(saved.view.port, 7555);
  assert.equal(saved.view.localOrigin, "http://neha-abc.localhost:7555");
  assert.equal(vm.runInContext("localSpaceNeedsStart", main.context), false);
  assert.equal(vm.runInContext("server.pid", main.context), 2);
});

test("a failed rebind is recovered by turning Remote Access off", async (t) => {
  const main = loadMain(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let attempts = 0;
  main.context.__attempts = () => {
    attempts += 1;
    return attempts;
  };
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      server = { pid: 1 };
      activeKey = null;
      stopSpace = async () => { server = undefined; };
      startSpace = async () => {
        const attempt = __attempts();
        if (attempt === 1) {
          const error = new Error("bind failed");
          error.portConflict = true;
          throw error;
        }
        server = { pid: 2 };
        return { child: server, listening: "http://127.0.0.1:7337", setup: null, browser: null };
      };
      discoverOrigin = async () => "http://neha-abc.localhost:7337";
    `,
    main.context,
  );
  main.context.__enabled = { ...ENABLED, port: 7443 };
  await vm.runInContext("setRemoteAccess(__enabled)", main.context);
  assert.equal(vm.runInContext("localSpaceNeedsStart", main.context), true);
  assert.equal(vm.runInContext("server", main.context), undefined);

  main.context.__enabled = { ...ENABLED, enabled: false, port: 7443 };
  const off = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(off.ok, true);
  assert.equal(off.view.enabled, false);
  assert.equal(off.view.running, true, "turning Remote Access off recovers the Local Space");
  assert.equal(vm.runInContext("localSpaceNeedsStart", main.context), false);
  assert.equal(vm.runInContext("server.pid", main.context), 2);
});

test("only launch-changing edits restart a running Local Space", async (t) => {
  const main = loadMain(t);
  const local = { localComputer: false };
  setModel(main, withRemoteAccess(withLocal(emptyModel(), local), ENABLED));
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
      restartLocalSpace = async () => { __restarts(); return true; };
    `,
    main.context,
  );
  main.context.__enabled = ENABLED;
  const save = () => vm.runInContext("setRemoteAccess(__enabled)", main.context);

  // The sleep switch never restarts a running child.
  main.context.__enabled = { ...ENABLED, preventSleep: false };
  const sleepOnly = JSON.parse(JSON.stringify(await save()));
  assert.equal(sleepOnly.view.preventSleep, false);
  assert.equal(restarts, 0);

  // Drafts saved while Remote Access is off also never restart.
  setModel(main, withRemoteAccess(withLocal(emptyModel(), local), { ...ENABLED, enabled: false }));
  vm.runInContext("server = { pid: 1 };", main.context);
  main.context.__enabled = { ...ENABLED, enabled: false, port: 7555 };
  const draft = JSON.parse(JSON.stringify(await save()));
  assert.equal(draft.view.port, 7555);
  assert.equal(restarts, 0);

  // A launch-facing change while on restarts once per save.
  setModel(main, withRemoteAccess(withLocal(emptyModel(), local), { ...ENABLED, port: 7555 }));
  vm.runInContext("server = { pid: 1 };", main.context);
  for (const changed of [
    { ...ENABLED, port: 7566 },
    { ...ENABLED, port: 7566, externalOrigin: "https://other.tailnet.ts.net" },
    { ...ENABLED, port: 7566, externalOrigin: "https://other.tailnet.ts.net", trustedProxies: "" },
  ]) {
    main.context.__enabled = changed;
    await save();
  }
  assert.equal(restarts, 3);
});

test("without a saved Local Space, saves and Connect phone never start one", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  let starts = 0;
  main.context.__starts = () => {
    starts += 1;
  };
  main.context.__launcher = 0;
  main.context.__spaces = 0;
  main.context.__enabled = ENABLED;
  vm.runInContext(
    `
      server = undefined;
      spaces = new Map();
      startSpace = async () => { __starts(); throw new Error("must not start"); };
      showMainWindow = () => {};
      showSpace = async () => { __spaces(); };
      showLauncher = () => { __launcher += 1; };
    `,
    main.context,
  );

  // A save while no Local Space entry exists only records the settings.
  const saved = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__enabled)", main.context)),
  );
  assert.equal(saved.ok, true);
  assert.equal(saved.view.running, false);
  assert.equal(starts, 0);

  // The same save again is not a retry of an unlisted Space either.
  await vm.runInContext("setRemoteAccess(__enabled)", main.context);
  assert.equal(starts, 0);

  // Connect phone guides the User to start This computer instead of starting
  // an unlisted Space behind the list.
  await vm.runInContext("connectPhoneFromMenu()", main.context);
  assert.equal(starts, 0);
  assert.equal(main.context.__launcher, 1, "the launcher is the guided path");
  assert.equal(main.context.__spaces, 0);
});

test("a menu turn-off tells the open trusted launcher and never a Space", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  const launcherSent = [];
  const spaceSent = [];
  main.context.__launcherSent = launcherSent;
  main.context.__spaceSent = spaceSent;
  vm.runInContext(
    `
      launcherView = {
        webContents: {
          isDestroyed: () => false,
          send: (...args) => __launcherSent.push(args),
        },
      };
      spaces.set("local", {
        key: "local",
        url: "http://neha-abc.localhost:7443/",
        origin: "http://neha-abc.localhost:7443",
        online: true,
        waiting: 0,
        lastUsed: 0,
        view: {
          webContents: {
            isDestroyed: () => false,
            send: (...args) => __spaceSent.push(args),
            getURL: () => "http://neha-abc.localhost:7443/",
            loadURL: async () => {},
          },
        },
      });
      server = {};
      restartLocalSpace = async () => true;
    `,
    main.context,
  );

  const result = JSON.parse(
    JSON.stringify(await vm.runInContext("turnOffRemoteAccess()", main.context)),
  );
  assert.equal(result.ok, true);
  assert.equal(launcherSent.length, 1, "the open launcher hears about the change");
  assert.equal(launcherSent[0][0], CHANNELS.remoteAccessChanged);
  assert.equal(launcherSent[0][1].enabled, false);
  assert.deepEqual(spaceSent, [], "a Space page never receives Remote Access state");
});

test("the Quit when window closes menu item refreshes the trusted launcher both ways", (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  const launcherSent = [];
  const spaceSent = [];
  main.context.__launcherSent = launcherSent;
  main.context.__spaceSent = spaceSent;
  const platform = main.context.process.platform;
  main.context.process.platform = "darwin";
  try {
    vm.runInContext(
      `
        launcherView = {
          webContents: {
            isDestroyed: () => false,
            send: (...args) => __launcherSent.push(args),
          },
        };
        spaces.set("local", {
          key: "local",
          url: "http://neha-abc.localhost:7443/",
          origin: "http://neha-abc.localhost:7443",
          online: true,
          waiting: 0,
          lastUsed: 0,
          view: {
            webContents: {
              isDestroyed: () => false,
              send: (...args) => __spaceSent.push(args),
              getURL: () => "http://neha-abc.localhost:7443/",
            },
          },
        });
        installMenu();
      `,
      main.context,
    );
    const toggle = () =>
      main.menu()[0].submenu.find((item) => item.label === "Quit when window closes");
    assert.ok(toggle(), "the macOS menu offers the preference");

    // Turning the preference on means closing the window really quits.
    toggle().click({ checked: true });
    assert.equal(launcherSent.length, 1, "the launcher hears about the change");
    assert.equal(launcherSent[0][0], CHANNELS.remoteAccessChanged);
    assert.equal(launcherSent[0][1].quitOnClose, true);
    assert.equal(toggle().checked, true, "the rebuilt menu shows the new state");
    assert.equal(vm.runInContext("model.quitOnClose", main.context), true);

    // Turning it off restores the hide-on-close behavior.
    toggle().click({ checked: false });
    assert.equal(launcherSent.length, 2);
    assert.equal(launcherSent[1][1].quitOnClose, false);
    assert.equal(vm.runInContext("model.quitOnClose", main.context), false);
    assert.deepEqual(spaceSent, [], "a Space page never receives Remote Access state");
  } finally {
    main.context.process.platform = platform;
  }
});

test("enabling relay Remote Access starts a stopped Local Space in the same save", async (t) => {
  const main = loadMain(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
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
        localUrl = "http://neha-abc.localhost:7337/";
        localOrigin = "http://neha-abc.localhost:7337";
        return localUrl;
      };
      restartLocalSpace = async () => { __restarted(); return true; };
    `,
    main.context,
  );
  main.context.__relay = { ...RELAY, relayToken: "invite-token" };
  const result = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__relay)", main.context)),
  );
  assert.equal(result.ok, true);
  assert.equal(result.warning, undefined);
  assert.equal(ensured, 1, "the first save starts the stopped Space");
  assert.equal(restarted, 0);
  assert.equal(result.view.running, true);
  assert.equal(result.view.hasRelayToken, true);
  assert.equal(
    fs.readFileSync(path.join(main.home, "space", "host", "relay-token"), "utf8"),
    "invite-token\n",
  );

  // The following identical save is a no-op while it runs.
  main.context.__relay = RELAY;
  await vm.runInContext("setRemoteAccess(__relay)", main.context);
  assert.equal(ensured, 1);
  assert.equal(restarted, 0);
});

test("Connect phone reports refusals and open failures instead of swallowing them", async (t) => {
  const main = loadMain(t, {
    fetch: async () => new Response("ok", { status: 200 }),
  });
  const launcherOpened = [];
  main.context.__launcherOpened = launcherOpened;
  vm.runInContext(
    `
      showMainWindow = () => {};
      showLauncher = async () => { __launcherOpened.push("launcher"); };
      showLocalStartFailure = () => {};
      showSpace = async (...args) => { __launcherOpened.push(["space", ...args]); };
    `,
    main.context,
  );

  // Direct access is on by default, so Remote Access off alone still pairs
  // (the next test); with both off there is nothing a phone could reach.
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), {
      ...emptyRemoteAccess(),
      enabled: false,
      direct: false,
    }),
  );
  assert.deepEqual(
    JSON.parse(JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context))),
    { ok: false, code: "pairing.remote_off", message: "Remote Access is off." },
  );

  // Enabled without a saved Local Space entry: guide to the launcher and say so.
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  assert.deepEqual(
    JSON.parse(JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context))),
    {
      ok: false,
      code: "pairing.local_not_running",
      message: "Start This computer before connecting a phone.",
    },
  );
  assert.equal(launcherOpened.length, 1);

  // A relay that cannot serve a QR is refused before opening the Space.
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));
  vm.runInContext("server = {}; relayReporter.authFailed();", main.context);
  const blocked = JSON.parse(
    JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context)),
  );
  assert.equal(blocked.ok, false);
  assert.equal(blocked.code, "pairing.relay_unavailable");
  assert.match(blocked.message, /relay/i);
  assert.equal(launcherOpened.length, 1, "no Space was opened for a dead relay");

  // A launcher that itself fails to open reports its own failure code.
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  vm.runInContext(
    `showLauncher = async () => { throw new Error("launcher failed"); };`,
    main.context,
  );
  assert.deepEqual(
    JSON.parse(JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context))),
    { ok: false, code: "pairing.launcher_failed", message: "launcher failed" },
  );
  vm.runInContext(
    `showLauncher = async () => { __launcherOpened.push("launcher"); };`,
    main.context,
  );
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));

  // A page that fails to open reports the failure with its message.
  vm.runInContext(
    `
      server = {};
      relayReporter.connected("https://abc.relay.example.com");
      showSpace = async () => { throw new Error("page failed to load"); };
    `,
    main.context,
  );
  await flush();
  const failed = JSON.parse(
    JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context)),
  );
  assert.deepEqual(failed, {
    ok: false,
    code: "pairing.open_failed",
    message: "page failed to load",
  });
  assert.equal(launcherOpened.at(-1), "launcher", "the launcher is the recovery path");

  // Once a Space page opens, the action reports success.
  vm.runInContext(
    `
      showSpace = async () => { __launcherOpened.push("space"); };
      localUrl = "http://neha-abc.localhost:7337/";
    `,
    main.context,
  );
  assert.deepEqual(
    JSON.parse(JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context))),
    { ok: true },
  );
});

test("Connect phone opens the pairing view on a pure direct Space with Remote Access off", async (t) => {
  const main = loadMain(t);
  const opened = [];
  main.context.__opened = opened;
  vm.runInContext(
    `
      showMainWindow = () => {};
      showLauncher = async () => { __opened.push(["launcher"]); };
      showLocalStartFailure = () => {};
      showSpace = async (...args) => { __opened.push(["space", ...args]); };
    `,
    main.context,
  );

  // Direct access alone pairs a device over the encrypted tunnel, so no web
  // relay has to be on or reachable for the action to open the Account view.
  setModel(
    main,
    withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), {
      ...emptyRemoteAccess(),
      enabled: false,
      directRelayUrl: "https://relay.example.com",
      directCaSha256: "ab".repeat(32),
    }),
  );
  const status = JSON.parse(JSON.stringify(vm.runInContext("remoteAccessStatus()", main.context)));
  assert.equal(status.enabled, false);
  assert.equal(status.relayStatus, null);
  assert.deepEqual(
    JSON.parse(JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context))),
    { ok: true },
  );
  // A Local Space that is not open yet loads with the fragment the web client
  // reads at mount; no relay state is consulted and the launcher stays shut.
  assert.deepEqual(JSON.parse(JSON.stringify(opened)), [
    ["space", "local", null, false, { fragment: "connect-phone" }],
  ]);
});

test("relay state transitions automatically refresh the menu and tray, block failed probes, and allow re-checking", async (t) => {
  const { trays, Tray } = recordingTray();
  let probeOutcome = { status: 502, body: "bad gateway" };
  const abortedSignals = [];
  const main = loadMain(t, {
    Tray,
    fetch: async (_url, options) => {
      if (options?.signal) {
        options.signal.addEventListener("abort", () => abortedSignals.push(true), { once: true });
      }
      if (probeOutcome.pending) {
        return new Promise((_resolve, reject) => {
          options?.signal?.addEventListener(
            "abort",
            () => {
              const error = new Error("aborted");
              error.name = "AbortError";
              reject(error);
            },
            { once: true },
          );
        });
      }
      return new Response(probeOutcome.body, { status: probeOutcome.status });
    },
  });
  const platform = main.context.process.platform;
  main.context.process.platform = "win32";
  try {
    setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));
    vm.runInContext(
      `
        server = {};
        showMainWindow = () => {};
        writeRelayToken("valid-token");
        installTray();
        installMenu();
      `,
      main.context,
    );
    // Read the live menu and tray WITHOUT calling installMenu():
    // relayReporter transitions must refresh both surfaces by themselves.
    const phoneItems = () => {
      const menuPhone = findRemoteAccessMenu(main).submenu.find(
        (item) => item.label === "Connect Phone…",
      );
      const trayRemote = trays[0].menu.find((item) => item.label?.startsWith("Remote Access:"));
      const trayPhone = trayRemote.submenu.find((item) => item.label === "Connect Phone…");
      return { menuPhone, trayPhone };
    };

    for (const state of ["authFailed", "disconnected"]) {
      vm.runInContext(`relayReporter.${state}();`, main.context);
      const { menuPhone, trayPhone } = phoneItems();
      assert.equal(menuPhone.enabled, false, state);
      assert.equal(trayPhone.enabled, false, state);
      const status = JSON.parse(
        JSON.stringify(vm.runInContext("remoteAccessStatus()", main.context)),
      );
      assert.equal(status.relayUrl, RELAY.relayUrl);
      assert.equal(status.mode, "relay");
      assert.equal(status.enabled, true);
      assert.equal(status.relayStatus, state === "authFailed" ? "auth_failed" : "disconnected");
    }

    // A connected tunnel whose 15-second probe fails must disable Connect Phone
    // in both menu and tray and refuse connectPhoneFromMenu().
    probeOutcome = { status: 404, body: "not found" };
    vm.runInContext("relayReporter.connected('https://abc.relay.example.com');", main.context);
    await flush();
    await flush();
    const failed = phoneItems();
    assert.equal(failed.menuPhone.enabled, false, "failed probe disables menu Connect Phone");
    assert.equal(failed.trayPhone.enabled, false, "failed probe disables tray Connect Phone");
    const blocked = JSON.parse(
      JSON.stringify(await vm.runInContext("connectPhoneFromMenu()", main.context)),
    );
    assert.equal(blocked.ok, false);
    assert.equal(blocked.code, "pairing.relay_unavailable");
    assert.match(blocked.message, /cannot reach/i);

    // Re-checking via testRemoteAccess() (no args) probes the connected relay
    // origin again and automatically re-enables the menu and tray once healthy.
    probeOutcome = { status: 200, body: "ok" };
    const rechecked = JSON.parse(
      JSON.stringify(await vm.runInContext("testRemoteAccess()", main.context)),
    );
    assert.equal(rechecked.ok, true);
    const connected = phoneItems();
    assert.equal(
      connected.menuPhone.enabled,
      undefined,
      "a healthy probe re-enables the menu action",
    );
    assert.equal(
      connected.trayPhone.enabled,
      undefined,
      "a healthy probe re-enables the tray action",
    );
    const status = JSON.parse(
      JSON.stringify(vm.runInContext("remoteAccessStatus()", main.context)),
    );
    assert.equal(status.relayStatus, "connected");
    assert.equal(status.relayProbeStatus, "ok");

    // Re-saving unchanged config while a probe is failed also triggers a re-probe.
    probeOutcome = { status: 502, body: "bad gateway" };
    await vm.runInContext("testRemoteAccess()", main.context);
    assert.equal(phoneItems().menuPhone.enabled, false);
    probeOutcome = { status: 200, body: "ok" };
    const saved = JSON.parse(
      JSON.stringify(
        await vm.runInContext("setRemoteAccess(selection.remoteAccessConfig(model))", main.context),
      ),
    );
    assert.equal(saved.ok, true);
    assert.equal(saved.view.relayProbeStatus, "probing");
    await flush();
    await flush();
    assert.equal(phoneItems().menuPhone.enabled, undefined);

    // Disconnecting aborts an in-flight probe immediately.
    probeOutcome = { pending: true };
    vm.runInContext("relayReporter.connected('https://abc.relay.example.com');", main.context);
    await flush();
    const beforeAbort = abortedSignals.length;
    vm.runInContext("relayReporter.disconnected();", main.context);
    await flush();
    assert.equal(abortedSignals.length, beforeAbort + 1);
    assert.equal(phoneItems().menuPhone.enabled, false);

    // A malformed fenced relay-token file is refused instead of treated as usable.
    const tokenPath = vm.runInContext("relayTokenFile()", main.context);
    fs.writeFileSync(tokenPath, "bad token with spaces\n", "utf8");
    const prepared = JSON.parse(
      JSON.stringify(vm.runInContext("prepareRelayToken()", main.context)),
    );
    assert.equal(prepared.ok, false);
    assert.equal(prepared.code, "remote_access.token_unreadable");
    assert.equal(vm.runInContext("hasRelayToken()", main.context), false);
  } finally {
    main.context.process.platform = platform;
  }
});

test("the Windows tray's Quit when window closes checkbox syncs the saved preference", (t) => {
  const { trays, Tray } = recordingTray();
  const main = loadMain(t, { Tray });
  const platform = main.context.process.platform;
  main.context.process.platform = "win32";
  const launcherSent = [];
  main.context.__launcherSent = launcherSent;
  try {
    setModel(main, withLocal(emptyModel(), { localComputer: false }));
    vm.runInContext(
      `
        showMainWindow = () => {};
        launcherView = {
          webContents: {
            isDestroyed: () => false,
            send: (...args) => __launcherSent.push(args),
          },
        };
        installTray();
        installMenu();
      `,
      main.context,
    );
    const checkbox = () => trays[0].menu.find((item) => item.label === "Quit when window closes");
    assert.equal(checkbox().type, "checkbox");
    assert.equal(checkbox().checked, false);

    checkbox().click({ checked: true });
    assert.equal(vm.runInContext("model.quitOnClose", main.context), true);
    assert.equal(checkbox().checked, true, "the rebuilt tray menu shows the new state");
    assert.equal(launcherSent.at(-1)[1].quitOnClose, true);

    checkbox().click({ checked: false });
    assert.equal(vm.runInContext("model.quitOnClose", main.context), false);
    assert.equal(checkbox().checked, false);
    assert.equal(launcherSent.at(-1)[1].quitOnClose, false);
  } finally {
    main.context.process.platform = platform;
  }
});

test("a packaged Windows tray uses icon.ico and the package ships it", (t) => {
  const main = loadMain(t);
  const platform = main.context.process.platform;
  const packaged = main.electron.app.isPackaged;
  main.context.process.platform = "win32";
  main.electron.app.isPackaged = true;
  main.context.process.resourcesPath = "C:/Neha/resources";
  let icon;
  try {
    icon = vm.runInContext("trayIconPath()", main.context);
  } finally {
    main.electron.app.isPackaged = packaged;
    delete main.context.process.resourcesPath;
    main.context.process.platform = platform;
  }
  assert.equal(icon.endsWith(path.join("resources", "icon.ico")), true, icon);

  const pkg = JSON.parse(fs.readFileSync(path.join(__dirname, "..", "package.json"), "utf8"));
  const resources = [...(pkg.build.extraResources ?? []), ...(pkg.build.win?.extraResources ?? [])];
  const icons = resources.filter((entry) => entry.to === "icon.ico");
  assert.equal(icons.length, 1, "icon.ico is listed once");
  assert.equal(icons[0].from, "build/icon.ico");
  assert.equal(
    fs.existsSync(path.join(__dirname, "..", "build", "icon.ico")),
    true,
    "the packaged icon exists",
  );
});

test("clearing the token while turning Remote Access off restarts a running relay Space", async (t) => {
  const main = loadMain(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));
  const token = path.join(main.home, "space", "host", "relay-token");
  fs.mkdirSync(path.dirname(token), { recursive: true });
  fs.writeFileSync(token, "saved-token\n", { mode: 0o600 });
  let restarts = 0;
  main.context.__restarts = () => {
    restarts += 1;
  };
  vm.runInContext(
    `
      computerControllers = new Map();
      spaces = new Map();
      server = { pid: 4 };
      activeKey = null;
      restartLocalSpace = async () => { __restarts(); return true; };
    `,
    main.context,
  );
  main.context.__relay = { ...RELAY, enabled: false, clearRelayToken: true };
  const result = JSON.parse(
    JSON.stringify(await vm.runInContext("setRemoteAccess(__relay)", main.context)),
  );
  assert.equal(result.ok, true);
  assert.equal(result.view.enabled, false);
  assert.equal(result.view.hasRelayToken, false);
  assert.equal(restarts, 1, "turning the relay off restarts the running child once");
  assert.equal(fs.existsSync(token), false);
});
