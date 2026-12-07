const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

function loadMain(t) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-main-lifecycle-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const handlers = new Map();
  const dialogs = [];
  let quitCalls = 0;
  const electron = {
    app: {
      isPackaged: false,
      getVersion: () => "0.0.0",
      requestSingleInstanceLock: () => true,
      on: (name, handler) => handlers.set(name, handler),
      once: () => {},
      removeListener: () => {},
      whenReady: () => ({ then: () => ({ catch: () => {} }) }),
      getPath: () => home,
      setPath: () => {},
      quit: () => { quitCalls += 1; },
      exit: () => {},
    },
    BrowserWindow: class {},
    WebContentsView: class {},
    dialog: {
      showErrorBox: () => {},
      showMessageBox: async (_window, options) => {
        dialogs.push(options);
        return { response: 0 };
      },
    },
    ipcMain: { handle: () => {} },
    Menu: { buildFromTemplate: (value) => value, setApplicationMenu: () => {} },
    net: { fetch: async () => new Response("Not found", { status: 404 }) },
    protocol: { registerSchemesAsPrivileged: () => {}, handle: () => {} },
    session: { defaultSession: {} },
    shell: { openExternal: async () => {}, openPath: async () => {} },
  };
  const logs = {
    configure: () => ({ info() {}, scope: () => ({ error() {} }) }),
    redactText: String,
    redactUrl: String,
    logFile: () => path.join(home, "neha-desktop.log"),
    tail: () => "",
  };
  const context = vm.createContext({
    require(name) {
      if (name === "electron") return electron;
      if (name === "./logs") return logs;
      if (name.startsWith("./")) return require(`../src/${name.slice(2)}`);
      return require(name);
    },
    __dirname: path.join(__dirname, "../src"),
    process: {
      env: { NEHA_DESKTOP_HOME: home },
      platform: process.platform,
      stdout: { write() {} },
      stderr: { write() {} },
    },
    console: { error() {} },
    URL,
    Response,
    AbortController,
    AbortSignal,
    TextDecoder,
    Date,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    setImmediate,
  });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "../src/main.js"), "utf8"), context);
  return { context, handlers, dialogs, home, quitCalls: () => quitCalls };
}

test("before-quit waits for the same in-flight cleanup instead of quitting early", async (t) => {
  const main = loadMain(t);
  let releaseDriver;
  let releaseSpace;
  const driver = new Promise((resolve) => { releaseDriver = resolve; });
  const space = new Promise((resolve) => { releaseSpace = resolve; });
  let localStops = 0;
  let spaceStops = 0;
  main.context.__driver = driver;
  main.context.__stopLocal = () => {
    localStops += 1;
    return Promise.resolve();
  };
  main.context.__stopSpace = () => {
    spaceStops += 1;
    return space;
  };
  vm.runInContext(
    "driverTask = __driver; stopLocalComputer = __stopLocal; stopSpace = __stopSpace;",
    main.context,
  );

  const first = vm.runInContext("cleanup()", main.context);
  const second = vm.runInContext("cleanup()", main.context);
  assert.equal(first, second, "normal quit and install share one cleanup task");
  assert.equal(vm.runInContext("cleanupDone", main.context), false);

  let prevented = false;
  main.handlers.get("before-quit")({ preventDefault: () => { prevented = true; } });
  assert.equal(prevented, true);
  assert.equal(vm.runInContext("userQuitting", main.context), true);
  assert.equal(main.quitCalls(), 0);

  releaseDriver();
  await flush();
  assert.equal(spaceStops, 1);
  assert.equal(main.quitCalls(), 0, "quit still waits for the Local Space to stop");

  releaseSpace();
  await first;
  await flush();
  assert.equal(localStops, 1);
  assert.equal(vm.runInContext("cleanupDone", main.context), true);
  assert.equal(main.quitCalls(), 1, "quit happens only after cleanup completes");
});

test("an aborted install makes a stopped Local Space startable again", async (t) => {
  const main = loadMain(t);
  main.context.__stopLocal = async () => {};
  main.context.__stopSpace = async () => {
    vm.runInContext("server = undefined", main.context);
  };
  vm.runInContext(
    "stopLocalComputer = __stopLocal; stopSpace = __stopSpace; server = {};",
    main.context,
  );
  await vm.runInContext("cleanup()", main.context);

  let starts = 0;
  let closed = 0;
  main.context.__startSpace = async () => {
    starts += 1;
    vm.runInContext("server = {}", main.context);
    return { child: {}, listening: "http://127.0.0.1:7337", invite: null, browser: null };
  };
  main.context.__discoverOrigin = async () => "http://neha-abc.localhost:7337";
  main.context.__closeLocal = () => { closed += 1; };
  vm.runInContext(
    `
      localUrl = "http://old.localhost:7337/";
      localOrigin = "http://old.localhost:7337";
      localListening = "http://127.0.0.1:7337";
      spaces.set("local", { key: "local", view: { webContents: { close() { __closeLocal(); } } } });
      activeKey = "local";
      startSpace = __startSpace;
      discoverOrigin = __discoverOrigin;
      recoverLocalSpaceAfterAbortedInstall();
    `,
    main.context,
  );
  assert.equal(starts, 0);
  assert.equal(closed, 1);
  assert.equal(vm.runInContext("localUrl", main.context), null);
  assert.equal(vm.runInContext("localOrigin", main.context), null);
  assert.equal(vm.runInContext("localListening", main.context), null);
  assert.equal(vm.runInContext('spaces.has("local")', main.context), false);
  assert.equal(vm.runInContext("activeKey", main.context), null);

  const url = await vm.runInContext("ensureLocalSpace(false)", main.context);
  assert.equal(starts, 1, "opening This computer starts a new server");
  assert.equal(url, "http://neha-abc.localhost:7337/");
  assert.equal(vm.runInContext("server !== undefined", main.context), true);
});

test("Local Space restart waits for a timed-out cleanup to finish", async (t) => {
  const main = loadMain(t);
  let releaseCleanup;
  main.context.__cleanupGate = new Promise((resolve) => { releaseCleanup = resolve; });
  vm.runInContext("cleanupTask = __cleanupGate", main.context);
  let starts = 0;
  main.context.__startSpace = async () => {
    starts += 1;
    return { child: {}, listening: "http://127.0.0.1:7337", invite: null, browser: null };
  };
  main.context.__discoverOrigin = async () => "http://neha-abc.localhost:7337";
  vm.runInContext(
    "startSpace = __startSpace; discoverOrigin = __discoverOrigin; recoverLocalSpaceAfterAbortedInstall();",
    main.context,
  );
  const opening = vm.runInContext("ensureLocalSpace(false)", main.context);
  await flush();
  assert.equal(starts, 0, "the old server may still hold the database lock");
  releaseCleanup();
  await opening;
  assert.equal(starts, 1);
});

test("the native menu explicitly reports an up-to-date manual check", async (t) => {
  const main = loadMain(t);
  main.context.__updater = {
    check: async () => ({ ok: true, status: "upToDate" }),
  };
  vm.runInContext("desktopUpdater = __updater", main.context);
  await vm.runInContext("checkForUpdateFromMenu()", main.context);
  assert.equal(main.dialogs.length, 1);
  assert.equal(main.dialogs[0].message, "Neha is up to date.");
});
