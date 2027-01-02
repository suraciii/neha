// The menu, tray, Connect-phone, and sleep-prevention wires the trusted shell
// assembles around Remote Access.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const { CHANNELS } = require("../src/ipc-channels");
const {
  emptyModel,
  emptyRemoteAccess,
  remoteAccessConfig,
  withLocal,
  withRemoteAccess,
} = require("../src/selection");
const {
  createFakeWindow,
  createRecordingTray,
  createTestShell,
  fakePid,
  flush,
} = require("./support/shell-harness");

// Synthetic Space pids used by the fake children below. The harness keeps a
// kill aimed at these numbers from reaching a real process on the runner.
for (const pid of [1, 2]) fakePid(pid);

function createWiringShell(t, options) {
  const main = createTestShell(t, options);
  // These tests wire the menu, tray, and Remote Access. Opening the Local Space
  // now always resumes its Computer watcher; stub it so its login poll does not
  // outlive the test.
  main.ctx.resumeLocalComputer = () => {};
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
  main.ctx.model = model;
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
  main.ctx.installMenu();
  return findRemoteAccessMenu(main);
}

test("the menu labels Remote Access from the saved settings", (t) => {
  const main = createWiringShell(t);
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
  const main = createWiringShell(t);
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  let restarts = 0;
  main.ctx.restartLocalSpace = async () => {
    restarts += 1;
    return true;
  };

  const result = await main.ctx.turnOffRemoteAccess();
  assert.equal(result.ok, true);
  assert.equal(restarts, 1);
  const body = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(body.remoteAccess.enabled, false);
  assert.equal(body.remoteAccess.externalOrigin, ENABLED.externalOrigin);
  assert.equal(remoteAccessMenu(main).submenu[0].label, "Remote Access: Off");

  // Turning off again changes nothing and does not restart the Space.
  await main.ctx.turnOffRemoteAccess();
  assert.equal(restarts, 1);
});

test("Connect phone asks an open page and loads the fragment on a first load", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  const sent = [];
  const opened = [];
  main.ctx.showMainWindow = () => {};
  main.ctx.server = {};
  main.ctx.localUrl = "http://neha-abc.localhost:7443/";
  const page = {
    isDestroyed: () => false,
    send: (...args) => sent.push(args),
    loadURL: async () => {},
    getURL: () => main.ctx.localUrl,
  };
  main.ctx.spaces.set("local", {
    key: "local",
    url: main.ctx.localUrl,
    origin: "http://neha-abc.localhost:7443",
    online: true,
    view: { webContents: page },
  });
  main.ctx.showSpace = async (...args) => {
    opened.push(args);
  };

  await main.ctx.connectPhoneFromMenu();
  assert.deepEqual(sent, [[CHANNELS.spaceOpenPhoneConnect]]);
  assert.deepEqual(opened, [["local"]], "an open page is focused only");
  opened.length = 0;

  // A page that is not loaded is opened with the fragment on its first load;
  // a second navigation after the fact would be same-document and the client
  // would never see it at mount.
  main.ctx.spaces.get("local").online = false;
  main.ctx.showSpace = async (key, handoff, fromRoot, options) => {
    opened.push([key, handoff, fromRoot, options]);
  };
  await main.ctx.connectPhoneFromMenu();
  assert.deepEqual(opened, [["local", null, false, { fragment: "connect-phone" }]]);
  assert.equal(sent.length, 1, "the event is for an open page only");

  // A page that disappears while the shell focuses it is not assumed open.
  main.ctx.server = {};
  main.ctx.localUrl = "http://neha-abc.localhost:7443/";
  main.ctx.spaces.set("local", {
    key: "local",
    url: main.ctx.localUrl,
    origin: "http://neha-abc.localhost:7443",
    online: true,
    view: {
      webContents: {
        isDestroyed: () => false,
        send: () => {},
        getURL: () => main.ctx.localUrl,
      },
    },
  });
  main.ctx.showSpace = async () => {
    main.ctx.spaces.get("local").view = {
      webContents: { isDestroyed: () => true, send: () => {} },
    };
  };
  assert.deepEqual(await main.ctx.connectPhoneFromMenu(), {
    ok: false,
    code: "pairing.local_unavailable",
    message: "The Local Space page is not available.",
  });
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
  const main = createWiringShell(t, { powerSaveBlocker });
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  main.ctx.server = {};
  main.ctx.updateSleepPrevention();
  assert.deepEqual(calls, [["start", "prevent-app-suspension"]]);

  main.ctx.server = undefined;
  main.ctx.updateSleepPrevention();
  assert.deepEqual(calls, [
    ["start", "prevent-app-suspension"],
    ["stop", 3],
  ]);

  // Quitting releases even if a Space start is still recorded as running.
  main.ctx.server = {};
  main.ctx.updateSleepPrevention();
  main.handlers.get("will-quit")();
  assert.deepEqual(calls.at(-1), ["stop", 3]);
  assert.equal(main.ctx.sleepBlocker.active(), false);
});

test("a voice call holds its own sleep blocker and unthrottles only its Space, independently of Remote Access", (t) => {
  const calls = [];
  const running = new Set();
  let nextId = 1;
  const powerSaveBlocker = {
    start(type) {
      const id = nextId;
      nextId += 1;
      running.add(id);
      calls.push(["start", type, id]);
      return id;
    },
    isStarted(id) {
      return running.has(id);
    },
    stop(id) {
      running.delete(id);
      calls.push(["stop", id]);
    },
  };
  const main = createWiringShell(t, { powerSaveBlocker });
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  main.ctx.server = {};
  main.ctx.updateSleepPrevention();
  assert.deepEqual(calls, [["start", "prevent-app-suspension", 1]]);

  const spaceKey = "https://voice.example";
  const throttling = [];
  main.ctx.spaces.set(spaceKey, {
    key: spaceKey,
    view: {
      webContents: {
        isDestroyed: () => false,
        send: () => {},
        setBackgroundThrottling: (allowed) => throttling.push(allowed),
      },
    },
  });
  const snapshot = (active) => ({
    signedIn: true,
    bots: [{ id: "b1", name: "Neha", primary: true }],
    voice: {
      active,
      botId: active ? "b1" : null,
      phase: active ? "listening" : "idle",
      muted: false,
      canVoice: true,
      canDictate: true,
    },
  });

  // The call starts a second blocker and relaxes its hidden Space view; Remote
  // Access keeps the blocker it already owns.
  main.ctx.updateCompanionSnapshot(spaceKey, snapshot(true));
  assert.deepEqual(throttling, [false]);
  assert.deepEqual(calls, [
    ["start", "prevent-app-suspension", 1],
    ["start", "prevent-app-suspension", 2],
  ]);
  assert.equal(main.ctx.sleepBlocker.active(), true);

  // Hanging up releases only the voice blocker and restores throttling.
  main.ctx.updateCompanionSnapshot(spaceKey, snapshot(false));
  assert.deepEqual(throttling, [false, true]);
  assert.deepEqual(calls.at(-1), ["stop", 2]);
  assert.equal(main.ctx.sleepBlocker.active(), true);

  // Quitting while a call is live releases both blockers and restores the view.
  main.ctx.updateCompanionSnapshot(spaceKey, snapshot(true));
  assert.deepEqual(calls.at(-1), ["start", "prevent-app-suspension", 3]);
  main.handlers.get("will-quit")();
  assert.deepEqual(throttling, [false, true, false, true]);
  assert.deepEqual(calls.slice(-2), [
    ["stop", 3],
    ["stop", 1],
  ]);
  assert.equal(main.ctx.sleepBlocker.active(), false);
  assert.equal(running.size, 0);
});

test("Remote access settings… focuses the trusted launcher at the section query", (t) => {
  const main = createWiringShell(t);
  const loads = [];
  const win = createFakeWindow();
  main.ctx.mainWindow = win;
  main.ctx.launcherView = {
    setBounds: () => {},
    webContents: {
      isDestroyed: () => false,
      loadURL: async (url) => loads.push(url),
    },
  };
  const item = remoteAccessMenu(main).submenu[1];
  item.click();
  assert.deepEqual(loads, ["neha://ui/desktop.html?remote-access=1"]);
  assert.equal(main.ctx.activeKey, "launcher");
  assert.equal(main.ctx.rootActive, false);
  assert.deepEqual(win.titles, ["Neha"]);
});

test("Remote Access settings remembers the Space it was opened from", async (t) => {
  const main = createWiringShell(t);
  const loads = [];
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
  main.ctx.mainWindow = createFakeWindow();
  main.ctx.launcherView = {
    setBounds: () => {},
    webContents: {
      isDestroyed: () => false,
      focus: () => {},
      loadURL: async (url) => loads.push(url),
    },
  };
  main.ctx.spaces.set("local", {
    key: "local",
    url: "http://neha-abc.localhost:7337/",
    origin: "http://neha-abc.localhost:7337",
    online: true,
    waiting: 0,
    view: spaceView,
  });
  main.ctx.installMenu = () => {};
  main.ctx.applyWindowTitle = () => {};
  main.ctx.maybeCapture = () => {};
  main.ctx.pushAttention = () => {};
  main.ctx.evictBeyondCap = () => {};
  main.ctx.writeModel = (next) => next;
  main.ctx.ensureLocalSpace = async () => "http://neha-abc.localhost:7337/";

  // Opening from a Space names it in the launcher address.
  main.ctx.activeKey = "local";
  main.ctx.rootActive = false;
  main.ctx.showRemoteAccessSettings();
  assert.deepEqual(loads, ["neha://ui/desktop.html?remote-access=1&return=local"]);
  assert.equal(main.ctx.activeKey, "launcher");

  // Showing a Space keeps the existing Space-switch behavior.
  await main.ctx.showSpace("local");
  assert.equal(main.ctx.activeKey, "local");

  // Opening from the launcher itself carries no return Space.
  main.ctx.showLauncher();
  assert.equal(loads.at(-1), "neha://ui/desktop.html");
  main.ctx.showRemoteAccessSettings();
  assert.equal(loads.at(-1), "neha://ui/desktop.html?remote-access=1");

  // Opening a root view works and is never captured as a return Space.
  main.ctx.rootView = rootView;
  main.ctx.rootOrigin = "https://example.com";
  await main.ctx.openRoot("https://example.com/");
  assert.equal(main.ctx.activeKey, null);
  assert.equal(main.ctx.rootActive, true);

  // An active root view is never captured as the return Space.
  main.ctx.activeKey = "local";
  main.ctx.rootActive = true;
  main.ctx.showRemoteAccessSettings();
  assert.equal(loads.at(-1), "neha://ui/desktop.html?remote-access=1");
});

test("a failed apply keeps the settings and reports a warning with a stopped view", async (t) => {
  const main = createWiringShell(t);
  setModel(main, emptyModel());
  main.ctx.server = {};
  main.ctx.restartLocalSpace = async () => {
    main.ctx.server = undefined;
    throw new Error("the Space could not listen on port 7443");
  };
  const result = await main.ctx.setRemoteAccess(ENABLED);
  assert.equal(result.ok, true);
  assert.equal(result.view.enabled, true);
  assert.equal(result.view.running, false);
  assert.match(result.warning, /could not listen/);
  assert.equal(result.warningCode, "remote_access.start_warning_failed");
  assert.equal("warningParams" in result, false);
  const body = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(body.remoteAccess.enabled, true, "the settings are still saved");

  // The action-taken port class names the port in the warning the page shows.
  main.ctx.server = {};
  main.ctx.restartLocalSpace = async () => {
    main.ctx.server = undefined;
    const error = new Error("port taken");
    error.portConflict = true;
    throw error;
  };
  const conflict = await main.ctx.setRemoteAccess({ ...ENABLED, port: 7555 });
  assert.match(conflict.warning, /7555/);
  assert.match(conflict.warning, /already in use/);
  assert.equal(conflict.warningCode, "remote_access.start_warning_port_in_use");
  assert.deepEqual(conflict.warningParams, { port: 7555 });
});

test("re-saving an enabled setting whose Space stopped retries the start", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  let ensured = 0;
  let restarted = 0;
  main.ctx.server = undefined;
  main.ctx.ensureLocalSpace = async () => {
    ensured += 1;
    main.ctx.server = {};
    main.ctx.localUrl = "http://neha-abc.localhost:7443/";
    main.ctx.localOrigin = "http://neha-abc.localhost:7443";
    main.ctx.localListening = "http://127.0.0.1:7443";
    return main.ctx.localUrl;
  };
  main.ctx.restartLocalSpace = async () => {
    restarted += 1;
    return true;
  };

  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  const result = await main.ctx.setRemoteAccess(ENABLED);
  assert.equal(ensured, 1, "an unchanged enabled save starts the stopped Space");
  assert.equal(restarted, 0);
  assert.equal(result.ok, true);
  assert.equal(result.view.running, true);
  assert.equal(result.warning, undefined);

  // Once it runs, the same save is a no-op again.
  const again = await main.ctx.setRemoteAccess(ENABLED);
  assert.equal(ensured, 1);
  assert.equal(again.view.running, true);
});

test("a menu disable queued behind a save leaves one owned child and a consistent menu", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  const events = [];
  let nextId = 0;
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.server = { id: 0 };
  main.ctx.stopSpace = async () => {
    events.push(["stop", main.ctx.server ? main.ctx.server.id : null]);
    main.ctx.server = undefined;
  };
  main.ctx.ensureLocalSpace = async () => {
    nextId += 1;
    const id = nextId;
    events.push(["start", id]);
    main.ctx.server = { id };
    main.ctx.localUrl = `http://neha-abc.localhost:${7400 + id}/`;
    main.ctx.localOrigin = `http://neha-abc.localhost:${7400 + id}`;
    main.ctx.localListening = `http://127.0.0.1:${7400 + id}`;
    if (id === 1) await gate;
    return main.ctx.localUrl;
  };

  const save = main.ctx.setRemoteAccess(ENABLED);
  const until = async (check) => {
    for (let attempt = 0; attempt < 200; attempt += 1) {
      if (check()) return;
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    throw new Error("the save never reached its start");
  };
  await until(() => events.some((event) => event[0] === "start" && event[1] === 1));

  const off = main.ctx.turnOffRemoteAccess();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(
    events,
    [
      ["stop", 0],
      ["start", 1],
    ],
    "the queued disable waits for the save",
  );

  release();
  const [saved, turned] = await Promise.all([save, off]);
  assert.equal(saved.ok, true);
  assert.equal(turned.ok, true);
  assert.deepEqual(events, [
    ["stop", 0],
    ["start", 1],
    ["stop", 1],
    ["start", 2],
  ]);
  assert.equal(main.ctx.server.id, 2, "exactly the last child is owned");
  const model = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(model.remoteAccess.enabled, false);
  const view = main.ctx.remoteAccessView();
  assert.equal(view.enabled, false);
  assert.equal(view.running, true);
  assert.equal(remoteAccessMenu(main).submenu[0].label, "Remote Access: Off");
});

test("a structurally invalid proxy list is refused before any restart", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let restarts = 0;
  main.ctx.server = {};
  main.ctx.restartLocalSpace = async () => {
    restarts += 1;
    return true;
  };
  for (const trustedProxies of ["127.0.0.1/99", "1.2.3.4/", "a,,b"]) {
    const result = await main.ctx.setRemoteAccess({ ...ENABLED, trustedProxies });
    assert.equal(result.ok, false, trustedProxies);
    assert.match(result.message, /trusted proxies/, trustedProxies);
    assert.equal(result.code, "remote_access.trusted_proxies_invalid", trustedProxies);
    assert.equal(main.ctx.server === undefined, false);
  }
  assert.equal(restarts, 0, "a refused save never stops the working Space");
  assert.equal(
    fs.existsSync(path.join(main.home, "desktop-space.json")),
    false,
    "a refused save writes nothing",
  );
});

test("the Windows status item uses the development .ico and mirrors Remote Access", (t) => {
  const { trays, Tray } = createRecordingTray();
  const main = createWiringShell(t, { Tray, platform: "win32" });
  let shown = 0;
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  main.ctx.showMainWindow = () => {
    shown += 1;
  };
  main.ctx.installTray();
  main.ctx.installMenu();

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
  const { trays, Tray } = createRecordingTray();
  const main = createWiringShell(t, { Tray, platform: "win32" });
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

  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  main.ctx.registerIpc();
  main.ctx.spaces.set("local", {
    key: "local",
    view: { webContents: spaceSender },
    waiting: 0,
    online: true,
  });
  main.ctx.rootView = { webContents: rootSender };
  main.ctx.mainWindow = createFakeWindow();
  main.ctx.launcherView = {
    setBounds: () => {},
    webContents: {
      isDestroyed: () => false,
      send: () => {},
      loadURL: async (url) => loads.push(url),
    },
  };
  main.ctx.installTray();
  main.ctx.installMenu();

  const handler = main.ipc.get(CHANNELS.setLocale);
  assert.ok(handler);

  // Reject root views, unknown senders, and non-allowlisted locales.
  assert.deepEqual(handler({ sender: rootSender, senderFrame: rootFrame }, "zh-CN"), { ok: false });
  assert.deepEqual(handler({ sender: unknownSender }, "zh-CN"), { ok: false });
  assert.deepEqual(handler({ sender: spaceSender, senderFrame: spaceFrame }, "fr-FR"), {
    ok: false,
  });

  // Explicit switch to zh-CN persists and refreshes tray + menu immediately.
  assert.deepEqual(handler({ sender: spaceSender, senderFrame: spaceFrame }, "zh-CN"), {
    ok: true,
    locale: "zh-CN",
  });
  const saved = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(saved.locale, "zh-CN");
  assert.equal(trays[0].tooltip, "Neha — 本地电脑：离线");
  assert.deepEqual(
    trays[0].menu.map((item) => item.label ?? item.type),
    [
      "打开 Neha",
      "separator",
      "本地电脑：离线",
      "在浏览器中打开",
      "远程访问：未开启",
      "separator",
      "保持电脑在线（防自动睡眠）",
      "防止这台电脑自动进入睡眠，让命令行、文件和后台任务保持在线。使用电池时自动暂停。",
      "保持桌面不自动锁屏",
      "插电时保持屏幕不自动锁屏，方便从手机操作桌面应用；手动锁屏仍会立即生效。仅建议在安全的私人环境开启。",
      "separator",
      "关闭窗口时退出",
      "separator",
      "退出 Neha",
    ],
  );

  // Initial bootstrap sync from another origin must not overwrite an explicit saved choice.
  assert.deepEqual(
    handler({ sender: spaceSender, senderFrame: spaceFrame }, "en-US", { initial: true }),
    { ok: true, locale: "zh-CN" },
  );
  assert.equal(trays[0].menu[0].label, "打开 Neha");

  // Opening Remote Access settings forwards the saved locale to the launcher.
  main.ctx.showRemoteAccessSettings();
  assert.deepEqual(loads, ["neha://ui/desktop.html?remote-access=1&locale=zh-CN"]);
});

test("cold start without a saved locale falls back to app.getLocale()", (t) => {
  const { trays, Tray } = createRecordingTray();
  const main = createWiringShell(t, { Tray, platform: "win32" });
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  main.electron.app.getPreferredSystemLanguages = () => {
    throw new Error("unsupported");
  };
  main.electron.app.getLocale = () => "zh-Hans-CN";
  main.ctx.installTray();
  main.ctx.installMenu();
  assert.equal(trays[0].tooltip, "Neha — 本地电脑：离线");
  assert.equal(trays[0].menu[0].label, "打开 Neha");
});

test("Connect phone works after first-run setup finishes in the same process", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  const sent = [];
  // The cached startup URL keeps the one-time /setup fragment; the live page
  // has already moved on to `/` after the client finished setup.
  let liveUrl = "http://neha-abc.localhost:7443/";
  main.ctx.showMainWindow = () => {};
  main.ctx.server = {};
  main.ctx.localUrl = "http://neha-abc.localhost:7443/setup#secret";
  main.ctx.localOrigin = "http://neha-abc.localhost:7443";
  const page = {
    isDestroyed: () => false,
    send: (...args) => sent.push(args),
    getURL: () => liveUrl,
    loadURL: async () => {},
  };
  main.ctx.spaces.set("local", {
    key: "local",
    url: "http://neha-abc.localhost:7443/setup#secret",
    origin: "http://neha-abc.localhost:7443",
    online: true,
    waiting: 0,
    lastUsed: 0,
    view: { webContents: page },
  });
  main.ctx.showSpace = async () => {};

  await main.ctx.connectPhoneFromMenu();
  assert.deepEqual(
    sent,
    [[CHANNELS.spaceOpenPhoneConnect]],
    "a completed setup page receives the event even though the cached URL still says setup",
  );

  // A page that is still on /setup keeps the bootstrap screen instead.
  liveUrl = "http://neha-abc.localhost:7443/setup#secret";
  await main.ctx.connectPhoneFromMenu();
  assert.equal(sent.length, 1);
});

test("a failed rebind is recovered by saving a free port", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let attempts = 0;
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.server = { pid: 1 };
  main.ctx.activeKey = null;
  main.ctx.stopSpace = async () => {
    main.ctx.server = undefined;
  };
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
      listening: "http://127.0.0.1:7555",
      setup: null,
      browser: null,
    };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7555";

  const failed = await main.ctx.setRemoteAccess({ ...ENABLED, port: 7443 });
  assert.equal(failed.ok, true);
  assert.match(failed.warning, /7443|already in use/);
  assert.equal(failed.warningCode, "remote_access.start_warning_port_in_use");
  assert.deepEqual(failed.warningParams, { port: 7443 });
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.localSpaceNeedsStart, true);

  // A different, free port is not a retry of the same draft, but the shell
  // still owes the User the Local Space it stopped.
  const saved = await main.ctx.setRemoteAccess({ ...ENABLED, port: 7555 });
  assert.equal(saved.ok, true);
  assert.equal(saved.warning, undefined);
  assert.equal(saved.warningCode, undefined);
  assert.equal(saved.view.running, true);
  assert.equal(saved.view.port, 7555);
  assert.equal(saved.view.localOrigin, "http://neha-abc.localhost:7555");
  assert.equal(main.ctx.localSpaceNeedsStart, false);
  assert.equal(main.ctx.server.pid, 2);
});

test("a failed rebind is recovered by turning Remote Access off", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let attempts = 0;
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.server = { pid: 1 };
  main.ctx.activeKey = null;
  main.ctx.stopSpace = async () => {
    main.ctx.server = undefined;
  };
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
      listening: "http://127.0.0.1:7337",
      setup: null,
      browser: null,
    };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7337";

  await main.ctx.setRemoteAccess({ ...ENABLED, port: 7443 });
  assert.equal(main.ctx.localSpaceNeedsStart, true);
  assert.equal(main.ctx.server, undefined);

  const off = await main.ctx.setRemoteAccess({ ...ENABLED, enabled: false, port: 7443 });
  assert.equal(off.ok, true);
  assert.equal(off.view.enabled, false);
  assert.equal(off.view.running, true, "turning Remote Access off recovers the Local Space");
  assert.equal(main.ctx.localSpaceNeedsStart, false);
  assert.equal(main.ctx.server.pid, 2);
});

test("only launch-changing edits restart a running Local Space", async (t) => {
  const main = createWiringShell(t);
  const local = { localComputer: false };
  setModel(main, withRemoteAccess(withLocal(emptyModel(), local), ENABLED));
  let restarts = 0;
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.server = { pid: 1 };
  main.ctx.activeKey = null;
  main.ctx.restartLocalSpace = async () => {
    restarts += 1;
    return true;
  };

  // The sleep switch never restarts a running child.
  const sleepOnly = await main.ctx.setRemoteAccess({ ...ENABLED, preventSleep: false });
  assert.equal(sleepOnly.view.preventSleep, false);
  assert.equal(restarts, 0);

  // Drafts saved while Remote Access is off also never restart.
  setModel(main, withRemoteAccess(withLocal(emptyModel(), local), { ...ENABLED, enabled: false }));
  main.ctx.server = { pid: 1 };
  const draft = await main.ctx.setRemoteAccess({ ...ENABLED, enabled: false, port: 7555 });
  assert.equal(draft.view.port, 7555);
  assert.equal(restarts, 0);

  // A launch-facing change while on restarts once per save.
  setModel(main, withRemoteAccess(withLocal(emptyModel(), local), { ...ENABLED, port: 7555 }));
  main.ctx.server = { pid: 1 };
  for (const changed of [
    { ...ENABLED, port: 7566 },
    { ...ENABLED, port: 7566, externalOrigin: "https://other.tailnet.ts.net" },
    { ...ENABLED, port: 7566, externalOrigin: "https://other.tailnet.ts.net", trustedProxies: "" },
  ]) {
    await main.ctx.setRemoteAccess(changed);
  }
  assert.equal(restarts, 3);
});

test("without a saved Local Space, saves and Connect phone never start one", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  let starts = 0;
  let launcher = 0;
  let spaces = 0;
  main.ctx.server = undefined;
  main.ctx.spaces = new Map();
  main.ctx.startSpace = async () => {
    starts += 1;
    throw new Error("must not start");
  };
  main.ctx.showMainWindow = () => {};
  main.ctx.showSpace = async () => {
    spaces += 1;
  };
  main.ctx.showLauncher = () => {
    launcher += 1;
  };

  // A save while no Local Space entry exists only records the settings.
  const saved = await main.ctx.setRemoteAccess(ENABLED);
  assert.equal(saved.ok, true);
  assert.equal(saved.view.running, false);
  assert.equal(starts, 0);

  // The same save again is not a retry of an unlisted Space either.
  await main.ctx.setRemoteAccess(ENABLED);
  assert.equal(starts, 0);

  // Connect phone guides the User to start This computer instead of starting
  // an unlisted Space behind the list.
  await main.ctx.connectPhoneFromMenu();
  assert.equal(starts, 0);
  assert.equal(launcher, 1, "the launcher is the guided path");
  assert.equal(spaces, 0);
});

test("a menu turn-off tells the open trusted launcher and never a Space", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  const launcherSent = [];
  const spaceSent = [];
  main.ctx.launcherView = {
    webContents: {
      isDestroyed: () => false,
      send: (...args) => launcherSent.push(args),
    },
  };
  main.ctx.spaces.set("local", {
    key: "local",
    url: "http://neha-abc.localhost:7443/",
    origin: "http://neha-abc.localhost:7443",
    online: true,
    waiting: 0,
    lastUsed: 0,
    view: {
      webContents: {
        isDestroyed: () => false,
        send: (...args) => spaceSent.push(args),
        getURL: () => "http://neha-abc.localhost:7443/",
        loadURL: async () => {},
      },
    },
  });
  main.ctx.server = {};
  main.ctx.restartLocalSpace = async () => true;

  const result = await main.ctx.turnOffRemoteAccess();
  assert.equal(result.ok, true);
  assert.equal(launcherSent.length, 1, "the open launcher hears about the change");
  assert.equal(launcherSent[0][0], CHANNELS.remoteAccessChanged);
  assert.equal(launcherSent[0][1].enabled, false);
  assert.deepEqual(spaceSent, [], "a Space page never receives Remote Access state");
});

test("the Quit when window closes menu item refreshes the trusted launcher both ways", (t) => {
  const main = createWiringShell(t, { platform: "darwin" });
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), ENABLED));
  const launcherSent = [];
  const spaceSent = [];
  main.ctx.launcherView = {
    webContents: {
      isDestroyed: () => false,
      send: (...args) => launcherSent.push(args),
    },
  };
  main.ctx.spaces.set("local", {
    key: "local",
    url: "http://neha-abc.localhost:7443/",
    origin: "http://neha-abc.localhost:7443",
    online: true,
    waiting: 0,
    lastUsed: 0,
    view: {
      webContents: {
        isDestroyed: () => false,
        send: (...args) => spaceSent.push(args),
        getURL: () => "http://neha-abc.localhost:7443/",
      },
    },
  });
  main.ctx.installMenu();

  const toggle = () =>
    main.menu()[0].submenu.find((item) => item.label === "Quit when window closes");
  assert.ok(toggle(), "the macOS menu offers the preference");

  // Turning the preference on means closing the window really quits.
  toggle().click({ checked: true });
  assert.equal(launcherSent.length, 1, "the launcher hears about the change");
  assert.equal(launcherSent[0][0], CHANNELS.remoteAccessChanged);
  assert.equal(launcherSent[0][1].quitOnClose, true);
  assert.equal(toggle().checked, true, "the rebuilt menu shows the new state");
  assert.equal(main.ctx.model.quitOnClose, true);

  // Turning it off restores the hide-on-close behavior.
  toggle().click({ checked: false });
  assert.equal(launcherSent.length, 2);
  assert.equal(launcherSent[1][1].quitOnClose, false);
  assert.equal(main.ctx.model.quitOnClose, false);
  assert.deepEqual(spaceSent, [], "a Space page never receives Remote Access state");
});

test("enabling relay Remote Access starts a stopped Local Space in the same save", async (t) => {
  const main = createWiringShell(t);
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  let ensured = 0;
  let restarted = 0;
  main.ctx.server = undefined;
  main.ctx.ensureLocalSpace = async () => {
    ensured += 1;
    main.ctx.server = {};
    main.ctx.localUrl = "http://neha-abc.localhost:7337/";
    main.ctx.localOrigin = "http://neha-abc.localhost:7337";
    return main.ctx.localUrl;
  };
  main.ctx.restartLocalSpace = async () => {
    restarted += 1;
    return true;
  };

  const result = await main.ctx.setRemoteAccess({ ...RELAY, relayToken: "invite-token" });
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
  await main.ctx.setRemoteAccess(RELAY);
  assert.equal(ensured, 1);
  assert.equal(restarted, 0);
});

test("Connect phone reports refusals and open failures instead of swallowing them", async (t) => {
  const main = createWiringShell(t, {
    fetch: async () => new Response("ok", { status: 200 }),
  });
  const launcherOpened = [];
  main.ctx.showMainWindow = () => {};
  main.ctx.showLauncher = async () => {
    launcherOpened.push("launcher");
  };
  main.ctx.showLocalStartFailure = () => {};
  main.ctx.showSpace = async (...args) => {
    launcherOpened.push(["space", ...args]);
  };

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
  assert.deepEqual(await main.ctx.connectPhoneFromMenu(), {
    ok: false,
    code: "pairing.remote_off",
    message: "Remote Access is off.",
  });

  // Enabled without a saved Local Space entry: guide to the launcher and say so.
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  assert.deepEqual(await main.ctx.connectPhoneFromMenu(), {
    ok: false,
    code: "pairing.local_not_running",
    message: "Start This computer before connecting a phone.",
  });
  assert.equal(launcherOpened.length, 1);

  // A relay that cannot serve a QR is refused before opening the Space.
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));
  main.ctx.server = {};
  main.ctx.relayReporter.authFailed();
  const blocked = await main.ctx.connectPhoneFromMenu();
  assert.equal(blocked.ok, false);
  assert.equal(blocked.code, "pairing.relay_unavailable");
  assert.match(blocked.message, /relay/i);
  assert.equal(launcherOpened.length, 1, "no Space was opened for a dead relay");

  // A launcher that itself fails to open reports its own failure code.
  setModel(main, withRemoteAccess(emptyModel(), ENABLED));
  main.ctx.showLauncher = async () => {
    throw new Error("launcher failed");
  };
  assert.deepEqual(await main.ctx.connectPhoneFromMenu(), {
    ok: false,
    code: "pairing.launcher_failed",
    message: "launcher failed",
  });
  main.ctx.showLauncher = async () => {
    launcherOpened.push("launcher");
  };
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));

  // A page that fails to open reports the failure with its message.
  main.ctx.server = {};
  main.ctx.relayReporter.connected("https://abc.relay.example.com");
  main.ctx.showSpace = async () => {
    throw new Error("page failed to load");
  };
  await flush();
  const failed = await main.ctx.connectPhoneFromMenu();
  assert.deepEqual(failed, {
    ok: false,
    code: "pairing.open_failed",
    message: "page failed to load",
  });
  assert.equal(launcherOpened.at(-1), "launcher", "the launcher is the recovery path");

  // Once a Space page opens, the action reports success.
  main.ctx.showSpace = async () => {
    launcherOpened.push("space");
  };
  main.ctx.localUrl = "http://neha-abc.localhost:7337/";
  assert.deepEqual(await main.ctx.connectPhoneFromMenu(), { ok: true });
});

test("Connect phone opens the pairing view on a pure direct Space with Remote Access off", async (t) => {
  const main = createWiringShell(t);
  const opened = [];
  main.ctx.showMainWindow = () => {};
  main.ctx.showLauncher = async () => {
    opened.push(["launcher"]);
  };
  main.ctx.showLocalStartFailure = () => {};
  main.ctx.showSpace = async (...args) => {
    opened.push(["space", ...args]);
  };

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
  const status = main.ctx.remoteAccessStatus();
  assert.equal(status.enabled, false);
  assert.equal(status.relayStatus, null);
  assert.deepEqual(await main.ctx.connectPhoneFromMenu(), { ok: true });
  // A Local Space that is not open yet loads with the fragment the web client
  // reads at mount; no relay state is consulted and the launcher stays shut.
  assert.deepEqual(opened, [["space", "local", null, false, { fragment: "connect-phone" }]]);
});

test("relay state transitions automatically refresh the menu and tray, block failed probes, and allow re-checking", async (t) => {
  const { trays, Tray } = createRecordingTray();
  let probeOutcome = { status: 502, body: "bad gateway" };
  const abortedSignals = [];
  const main = createWiringShell(t, {
    Tray,
    platform: "win32",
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
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));
  main.ctx.server = {};
  main.ctx.showMainWindow = () => {};
  main.ctx.writeRelayToken("valid-token");
  main.ctx.installTray();
  main.ctx.installMenu();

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
    main.ctx.relayReporter[state]();
    const { menuPhone, trayPhone } = phoneItems();
    assert.equal(menuPhone.enabled, false, state);
    assert.equal(trayPhone.enabled, false, state);
    const status = main.ctx.remoteAccessStatus();
    assert.equal(status.relayUrl, RELAY.relayUrl);
    assert.equal(status.mode, "relay");
    assert.equal(status.enabled, true);
    assert.equal(status.relayStatus, state === "authFailed" ? "auth_failed" : "disconnected");
  }

  // A connected tunnel whose 15-second probe fails must disable Connect Phone
  // in both menu and tray and refuse connectPhoneFromMenu().
  probeOutcome = { status: 404, body: "not found" };
  main.ctx.relayReporter.connected("https://abc.relay.example.com");
  await flush();
  await flush();
  const failed = phoneItems();
  assert.equal(failed.menuPhone.enabled, false, "failed probe disables menu Connect Phone");
  assert.equal(failed.trayPhone.enabled, false, "failed probe disables tray Connect Phone");
  const blocked = await main.ctx.connectPhoneFromMenu();
  assert.equal(blocked.ok, false);
  assert.equal(blocked.code, "pairing.relay_unavailable");
  assert.match(blocked.message, /cannot reach/i);

  // Re-checking via testRemoteAccess() (no args) probes the connected relay
  // origin again and automatically re-enables the menu and tray once healthy.
  probeOutcome = { status: 200, body: "ok" };
  const rechecked = await main.ctx.testRemoteAccess();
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
  const status = main.ctx.remoteAccessStatus();
  assert.equal(status.relayStatus, "connected");
  assert.equal(status.relayProbeStatus, "ok");

  // Re-saving unchanged config while a probe is failed also triggers a re-probe.
  probeOutcome = { status: 502, body: "bad gateway" };
  await main.ctx.testRemoteAccess();
  assert.equal(phoneItems().menuPhone.enabled, false);
  probeOutcome = { status: 200, body: "ok" };
  const saved = await main.ctx.setRemoteAccess(remoteAccessConfig(main.ctx.model));
  assert.equal(saved.ok, true);
  assert.equal(saved.view.relayProbeStatus, "probing");
  await flush();
  await flush();
  assert.equal(phoneItems().menuPhone.enabled, undefined);

  // Disconnecting aborts an in-flight probe immediately.
  probeOutcome = { pending: true };
  main.ctx.relayReporter.connected("https://abc.relay.example.com");
  await flush();
  const beforeAbort = abortedSignals.length;
  main.ctx.relayReporter.disconnected();
  await flush();
  assert.equal(abortedSignals.length, beforeAbort + 1);
  assert.equal(phoneItems().menuPhone.enabled, false);

  // A malformed fenced relay-token file is refused instead of treated as usable.
  const tokenPath = main.ctx.relayTokenFile();
  fs.writeFileSync(tokenPath, "bad token with spaces\n", "utf8");
  const prepared = main.ctx.prepareRelayToken();
  assert.equal(prepared.ok, false);
  assert.equal(prepared.code, "remote_access.token_unreadable");
  assert.equal(main.ctx.hasRelayToken(), false);
});

test("the Windows tray's Quit when window closes checkbox syncs the saved preference", (t) => {
  const { trays, Tray } = createRecordingTray();
  const main = createWiringShell(t, { Tray, platform: "win32" });
  const launcherSent = [];
  setModel(main, withLocal(emptyModel(), { localComputer: false }));
  main.ctx.showMainWindow = () => {};
  main.ctx.launcherView = {
    webContents: {
      isDestroyed: () => false,
      send: (...args) => launcherSent.push(args),
    },
  };
  main.ctx.installTray();
  main.ctx.installMenu();

  const checkbox = () => trays[0].menu.find((item) => item.label === "Quit when window closes");
  assert.equal(checkbox().type, "checkbox");
  assert.equal(checkbox().checked, false);

  checkbox().click({ checked: true });
  assert.equal(main.ctx.model.quitOnClose, true);
  assert.equal(checkbox().checked, true, "the rebuilt tray menu shows the new state");
  assert.equal(launcherSent.at(-1)[1].quitOnClose, true);

  checkbox().click({ checked: false });
  assert.equal(main.ctx.model.quitOnClose, false);
  assert.equal(checkbox().checked, false);
  assert.equal(launcherSent.at(-1)[1].quitOnClose, false);
});

test("a packaged Windows tray uses icon.ico and the package ships it", (t) => {
  const main = createWiringShell(t, { platform: "win32", resourcesPath: "C:/Neha/resources" });
  main.electron.app.isPackaged = true;
  const icon = main.ctx.trayIconPath();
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
  const main = createWiringShell(t);
  setModel(main, withRemoteAccess(withLocal(emptyModel(), { localComputer: false }), RELAY));
  const token = path.join(main.home, "space", "host", "relay-token");
  fs.mkdirSync(path.dirname(token), { recursive: true });
  fs.writeFileSync(token, "saved-token\n", { mode: 0o600 });
  let restarts = 0;
  main.ctx.computerControllers = new Map();
  main.ctx.spaces = new Map();
  main.ctx.server = { pid: 4 };
  main.ctx.activeKey = null;
  main.ctx.restartLocalSpace = async () => {
    restarts += 1;
    return true;
  };
  const result = await main.ctx.setRemoteAccess({
    ...RELAY,
    enabled: false,
    clearRelayToken: true,
  });
  assert.equal(result.ok, true);
  assert.equal(result.view.enabled, false);
  assert.equal(result.view.hasRelayToken, false);
  assert.equal(restarts, 1, "turning the relay off restarts the running child once");
  assert.equal(fs.existsSync(token), false);
});
