const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const { CLEANUP_TIMEOUT_MS, STATUS, createUpdater } = require("../src/updater");

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

function fakeClock() {
  let now = 0;
  let nextId = 1;
  const tasks = new Map();
  return {
    setTimeout(callback, delay = 0) {
      const id = nextId++;
      tasks.set(id, { callback, at: now + delay, interval: 0 });
      return id;
    },
    clearTimeout(id) { tasks.delete(id); },
    setInterval(callback, delay) {
      const id = nextId++;
      tasks.set(id, { callback, at: now + delay, interval: delay });
      return id;
    },
    clearInterval(id) { tasks.delete(id); },
    advance(milliseconds) {
      const end = now + milliseconds;
      for (;;) {
        const due = [...tasks.entries()]
          .filter(([, task]) => task.at <= end)
          .sort((a, b) => a[1].at - b[1].at)[0];
        if (!due) break;
        const [id, task] = due;
        now = task.at;
        if (task.interval > 0) task.at += task.interval;
        else tasks.delete(id);
        task.callback();
      }
      now = end;
    },
  };
}

function loadMain(t, options = {}) {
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
      whenReady: () => ({
        then: (callback) => {
          options.onReady?.(callback);
          return { catch: () => {} };
        },
      }),
      getPath: () => home,
      setPath: () => {},
      quit: () => {
        let prevented = false;
        handlers.get("before-quit")?.({ preventDefault: () => { prevented = true; } });
        if (!prevented) quitCalls += 1;
      },
      exit: () => {},
    },
    BrowserWindow: class {},
    WebContentsView: class {},
    dialog: {
      showErrorBox: () => {},
      showMessageBox: async (windowOrOptions, maybeOptions) => {
        dialogs.push(maybeOptions ?? windowOrOptions);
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
      if (options.modules?.[name]) return options.modules[name];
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
    setTimeout: options.timers?.setTimeout ?? setTimeout,
    clearTimeout: options.timers?.clearTimeout ?? clearTimeout,
    setInterval: options.timers?.setInterval ?? setInterval,
    clearInterval: options.timers?.clearInterval ?? clearInterval,
    setImmediate,
  });
  vm.runInContext(fs.readFileSync(path.join(__dirname, "../src/main.js"), "utf8"), context);
  return { context, handlers, dialogs, home, electron, quitCalls: () => quitCalls };
}

test("the Local Computer watcher uses the unified Host cookie", (t) => {
  const main = loadMain(t);
  assert.equal(
    vm.runInContext(
      `sessionCookieName("http://neha-abc.localhost:7337")`,
      main.context,
    ),
    "neha_host",
  );
  assert.throws(() =>
    vm.runInContext(`sessionCookieName("https://neha.example")`, main.context),
    /not a local Space origin/,
  );
});

test("a flat-home upgrade archives the paired Computer with the old Space", (t) => {
  const main = loadMain(t);
  const space = path.join(main.home, "space");
  const computer = path.join(main.home, "computer");
  const workspace = path.join(main.home, "workspace");
  fs.mkdirSync(path.join(space, "db"), { recursive: true });
  fs.writeFileSync(path.join(space, "db", "neha.sqlite3"), "old record");
  fs.mkdirSync(computer, { recursive: true });
  fs.writeFileSync(
    path.join(computer, "computer.json"),
    JSON.stringify({ space_url: "http://neha-old.localhost", token: "old-token" }),
  );
  fs.mkdirSync(workspace, { recursive: true });
  fs.writeFileSync(path.join(workspace, "proof.txt"), "old workspace");

  vm.runInContext("archiveLegacySpaceHome()", main.context);

  for (const name of ["space", "computer", "workspace"]) {
    assert.equal(fs.existsSync(path.join(main.home, name)), false);
  }
  const names = fs.readdirSync(main.home);
  const archivedSpace = names.find((name) => name.startsWith("neha.home.alpha-"));
  const archivedComputer = names.find((name) => name.startsWith("computer.alpha-"));
  const archivedWorkspace = names.find((name) => name.startsWith("workspace.alpha-"));
  assert.ok(archivedSpace && archivedComputer && archivedWorkspace);
  assert.equal(
    fs.readFileSync(path.join(main.home, archivedSpace, "db", "neha.sqlite3"), "utf8"),
    "old record",
  );
  assert.equal(
    fs.readFileSync(path.join(main.home, archivedComputer, "computer.json"), "utf8"),
    JSON.stringify({ space_url: "http://neha-old.localhost", token: "old-token" }),
  );
  assert.equal(
    fs.readFileSync(path.join(main.home, archivedWorkspace, "proof.txt"), "utf8"),
    "old workspace",
  );
});

test("an archive rename failure still reaches the Space chooser", async (t) => {
  let ready;
  const main = loadMain(t, {
    onReady: (callback) => { ready = callback; },
    modules: {
      "./updater": {
        createDesktopUpdater: () => ({
          subscribe() {},
          start() {},
          stop() {},
        }),
      },
    },
  });
  const space = path.join(main.home, "space");
  fs.mkdirSync(path.join(space, "db"), { recursive: true });
  fs.writeFileSync(path.join(space, "db", "neha.sqlite3"), "old record");
  fs.mkdirSync(path.join(main.home, "computer"), { recursive: true });
  fs.writeFileSync(path.join(main.home, "computer", "computer.json"), "{}");
  t.mock.method(fs, "renameSync", () => {
    throw Object.assign(new Error("permission denied"), { code: "EACCES" });
  });
  let chooser = false;
  vm.runInContext(`
    installUiProtocol = () => {};
    installTray = () => {};
    createWindow = () => {};
    registerIpc = () => {};
    installMenu = () => {};
    openSavedSpace = async () => { throw new Error("offline"); };
    showLauncher = async () => { __chooser = true; };
  `, main.context);
  main.context.__chooser = false;
  await ready();
  chooser = main.context.__chooser;
  assert.equal(chooser, true);
  assert.ok(main.dialogs.some((dialog) =>
    dialog.type === "warning" &&
    dialog.message.includes(space) &&
    dialog.message.includes("permission denied"),
  ));
  assert.equal(
    fs.readFileSync(path.join(space, "db", "neha.sqlite3"), "utf8"),
    "old record",
  );
  assert.equal(
    fs.readFileSync(path.join(main.home, "computer", "computer.json"), "utf8"),
    "{}",
  );
});

function fakeChild(clock, closeDelay) {
  const child = new EventEmitter();
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.kill = () => {
    if (child.killed) return;
    child.killed = true;
    clock.setTimeout(() => {
      child.exitCode = 0;
      child.emit("close", 0, null);
    }, closeDelay);
  };
  return child;
}

function localSpaceStarter(main, clock) {
  let closeDelay = 0;
  main.context.__startSpace = () => {
    const child = fakeChild(clock, closeDelay);
    main.context.__serverChild = child;
    vm.runInContext("server = __serverChild", main.context);
    return Promise.resolve({
      child,
      listening: "http://127.0.0.1:7337",
      invite: null,
      browser: null,
    });
  };
  main.context.__discoverOrigin = async () => "http://neha-abc.localhost:7337";
  vm.runInContext(
    "startSpace = __startSpace; discoverOrigin = __discoverOrigin;",
    main.context,
  );
  return {
    async start(delay) {
      closeDelay = delay;
      await vm.runInContext("ensureLocalSpace(false)", main.context);
      return main.context.__serverChild;
    },
  };
}

function readyUpdater(main, clock, home, options = {}) {
  const autoUpdater = options.autoUpdater ?? new EventEmitter();
  if (!options.autoUpdater) {
    Object.assign(autoUpdater, {
      autoDownload: true,
      autoInstallOnAppQuit: false,
      allowPrerelease: false,
      allowDowngrade: false,
      async checkForUpdates() {
        autoUpdater.emit("checking-for-update");
        const info = { version: "0.2.1" };
        autoUpdater.emit("update-available", info);
        return { updateInfo: info };
      },
      async downloadUpdate() {
        autoUpdater.emit("download-progress", { percent: 100 });
        autoUpdater.emit("update-downloaded", { version: "0.2.1" });
      },
      quitAndInstall() {},
    });
  }
  const updater = createUpdater({
    app: { isPackaged: true, getVersion: () => "0.2.0" },
    env: {},
    fs: options.fs ?? fs,
    path,
    autoUpdater,
    electronAutoUpdater: options.electronAutoUpdater ?? new EventEmitter(),
    userDataDir: () => home,
    spaceHome: () => path.join(home, "space"),
    currentVersion: "0.2.0",
    quiesce: () => vm.runInContext("quiesce()", main.context),
    getQuitState: () => vm.runInContext("({ quitting, cleanupDone, userQuitting })", main.context),
    setQuitState: (next) => {
      main.context.__nextQuitState = next;
      vm.runInContext(
        "quitting = __nextQuitState.quitting; cleanupDone = __nextQuitState.cleanupDone;",
        main.context,
      );
    },
    onInstallAborted: () => vm.runInContext("recoverLocalSpaceAfterAbortedInstall()", main.context),
    localState: () => ({}),
    log: () => {},
    openExternal: async () => {},
    timers: clock,
    waitForInstallExit: options.waitForInstallExit ?? (() => new Promise(() => {})),
  });
  updater.__autoUpdater = autoUpdater;
  return updater;
}

function nsisContractUpdater(main) {
  const autoUpdater = new EventEmitter();
  const electronAutoUpdater = new EventEmitter();
  let fails = true;
  let launches = 0;
  let ignored = 0;
  Object.assign(autoUpdater, {
    autoDownload: true,
    autoInstallOnAppQuit: false,
    allowPrerelease: false,
    allowDowngrade: false,
    quitAndInstallCalled: false,
    async checkForUpdates() {
      autoUpdater.emit("checking-for-update");
      const info = { version: "0.2.1" };
      autoUpdater.emit("update-available", info);
      return { updateInfo: info };
    },
    async downloadUpdate() {
      autoUpdater.emit("update-downloaded", { version: "0.2.1" });
    },
    quitAndInstall() {
      if (this.quitAndInstallCalled) {
        ignored += 1;
        return;
      }
      this.quitAndInstallCalled = true;
      launches += 1;
      if (fails) queueMicrotask(() => autoUpdater.emit("error", new Error("spawn EPERM")));
      // BaseUpdater schedules this after install() returns true, before an
      // asynchronous spawn failure necessarily reaches the error listener.
      setImmediate(() => {
        electronAutoUpdater.emit("before-quit-for-update");
        main.electron.app.quit();
      });
    },
  });
  return {
    autoUpdater,
    electronAutoUpdater,
    launches: () => launches,
    ignored: () => ignored,
    succeed() { fails = false; },
  };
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
  assert.equal(vm.runInContext("cleanupDone", main.context), false);

  const url = await vm.runInContext("ensureLocalSpace(false)", main.context);
  assert.equal(starts, 1, "opening This computer starts a new server");
  assert.equal(url, "http://neha-abc.localhost:7337/");
  assert.equal(vm.runInContext("server !== undefined", main.context), true);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);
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

test("a late cleanup completion cannot mark a restarted Local Space as cleaned", async (t) => {
  const clock = fakeClock();
  const main = loadMain(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const first = await local.start(20_000);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);

  let failBackup = false;
  const updaterFs = {
    ...fs,
    copyFileSync(...args) {
      if (failBackup) throw new Error("disk full");
      return fs.copyFileSync(...args);
    },
  };
  const updater = readyUpdater(main, clock, main.home, { fs: updaterFs });
  t.after(() => updater.dispose());
  await updater.check({ manual: true });

  const firstInstall = updater.install({ confirmed: true });
  await flush();
  assert.equal(first.killed, true);
  clock.advance(CLEANUP_TIMEOUT_MS);
  assert.equal((await firstInstall).reason, "cleanup-timeout");
  assert.equal(vm.runInContext("cleanupDone", main.context), false);
  assert.equal(vm.runInContext("localUrl", main.context), null);

  // The original cleanup finishes naturally after the updater already timed out.
  clock.advance(5_000);
  await flush();
  assert.equal(first.exitCode, 0);
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);

  const second = await local.start(1_000);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);
  const db = path.join(main.home, "space", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  failBackup = true;
  const secondInstall = updater.install({ confirmed: true });
  await flush();
  assert.equal(second.killed, true, "the next install must not skip cleanup");
  clock.advance(1_000);
  assert.equal((await secondInstall).reason, "backup-failed");
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);

  const third = await local.start(1_000);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);
  let prevented = false;
  main.handlers.get("before-quit")({ preventDefault: () => { prevented = true; } });
  await flush();
  assert.equal(prevented, true);
  assert.equal(third.killed, true, "normal quit must stop the restarted Local Space");
  assert.equal(main.quitCalls(), 0);
  clock.advance(1_000);
  await flush();
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(vm.runInContext("cleanupDone", main.context), true);
  assert.equal(main.quitCalls(), 1, "quit happens after the restarted service stops");
});

test("an immediate quit after an install timeout waits for the real late cleanup", async (t) => {
  const clock = fakeClock();
  const main = loadMain(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(20_000);
  const updater = readyUpdater(main, clock, main.home);
  t.after(() => updater.dispose());
  await updater.check({ manual: true });

  const installing = updater.install({ confirmed: true });
  await flush();
  clock.advance(CLEANUP_TIMEOUT_MS);
  assert.equal((await installing).reason, "cleanup-timeout");

  let prevented = false;
  main.handlers.get("before-quit")({ preventDefault: () => { prevented = true; } });
  await flush();
  assert.equal(prevented, true);
  assert.equal(child.killed, true);
  assert.equal(main.quitCalls(), 0, "the late cleanup still owns the process exit");

  clock.advance(5_000);
  await flush();
  assert.equal(child.exitCode, 0);
  assert.equal(vm.runInContext("server", main.context), undefined);
  assert.equal(vm.runInContext("cleanupDone", main.context), true);
  assert.equal(main.quitCalls(), 1);
});

test("installation quiesces a Local Computer that starts during cleanup", async (t) => {
  const clock = fakeClock();
  const main = loadMain(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(1_000);
  main.electron.session.defaultSession.cookies = { get: async () => [] };
  vm.runInContext(
    `
      model.local = { localComputer: true };
      localOrigin = "http://neha-abc.localhost:7337";
      localListening = "http://127.0.0.1:7337";
      installDriver = () => {};
    `,
    main.context,
  );
  const updater = readyUpdater(main, clock, main.home, { waitForInstallExit: async () => {} });
  t.after(() => updater.dispose());
  await updater.check({ manual: true });
  let installerCalls = 0;
  let servicesAtInstall;
  updater.__autoUpdater.quitAndInstall = () => {
    installerCalls += 1;
    servicesAtInstall = vm.runInContext("hasLocalServices()", main.context);
  };

  const installing = updater.install({ confirmed: true });
  await flush();
  assert.equal(child.killed, true);
  vm.runInContext("resumeLocalComputer()", main.context);
  assert.equal(vm.runInContext("loginWatcher !== undefined", main.context), true);

  clock.advance(1_000);
  assert.equal((await installing).ok, true);
  assert.equal(installerCalls, 1);
  assert.equal(servicesAtInstall, false, "the installer starts only after the new watcher stops");
  assert.equal(vm.runInContext("loginWatcher", main.context), undefined);
  assert.equal(vm.runInContext("cleanupDone", main.context), true);
});

test("a missing installer clears its task and a fresh install launches once", async (t) => {
  const clock = fakeClock();
  const main = loadMain(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(1_000);
  const updater = readyUpdater(main, clock, main.home, { waitForInstallExit: async () => {} });
  t.after(() => updater.dispose());
  updater.__autoUpdater.installerPath = path.join(main.home, "missing-installer.exe");
  await updater.check({ manual: true });

  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "installer-missing");
  assert.equal(updater.getState().status, STATUS.ERROR);
  assert.equal(updater.getState().availableVersion, null);
  assert.equal(child.killed, false, "the running Local Space is not stopped");
  assert.equal(vm.runInContext("server", main.context), child);
  assert.equal(vm.runInContext("quitting", main.context), false);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);
  assert.equal(main.quitCalls(), 0);

  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "0.2.1");

  const installer = path.join(main.home, "installer.exe");
  fs.writeFileSync(installer, "installer");
  updater.__autoUpdater.installerPath = installer;
  let launches = 0;
  updater.__autoUpdater.quitAndInstall = () => { launches += 1; };
  const retry = updater.install({ confirmed: true });
  await flush();
  assert.equal(child.killed, true);
  clock.advance(1_000);
  assert.equal((await retry).ok, true);
  assert.equal(launches, 1, "the second install creates a new task and launches once");
  assert.equal(main.quitCalls(), 0);
});

test("a late NSIS library quit is blocked after failure and a retry can launch", async (t) => {
  const clock = fakeClock();
  const main = loadMain(t, { timers: clock });
  const nsis = nsisContractUpdater(main);
  assert.notEqual(nsis.autoUpdater, nsis.electronAutoUpdater);
  let resolveExit;
  const exited = new Promise((resolve) => { resolveExit = resolve; });
  const updater = readyUpdater(main, clock, main.home, {
    autoUpdater: nsis.autoUpdater,
    electronAutoUpdater: nsis.electronAutoUpdater,
    waitForInstallExit: () => exited,
  });
  t.after(() => updater.dispose());
  main.context.__updater = updater;
  vm.runInContext("desktopUpdater = __updater", main.context);
  await updater.check({ manual: true });

  const failed = await updater.install({ confirmed: true });
  await flush();
  assert.equal(failed.ok, false);
  assert.equal(failed.error, "spawn EPERM");
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(nsis.autoUpdater.quitAndInstallCalled, false, "the failed install latch is reset");
  assert.equal(main.quitCalls(), 0, "the library's late quit must not close the recovered app");
  assert.equal(vm.runInContext("quitting", main.context), false);

  main.electron.app.quit();
  await flush();
  assert.equal(main.quitCalls(), 1, "a real user quit still exits");

  // The mock app does not actually terminate. Reset only its quit flags to
  // exercise the retry path in the same main-process instance.
  vm.runInContext("quitting = false; userQuitting = false; cleanupDone = false;", main.context);
  nsis.succeed();
  const retry = updater.install({ confirmed: true });
  await flush();
  await flush();
  assert.equal(nsis.launches(), 2);
  assert.equal(nsis.ignored(), 0, "the retry reaches launch instead of being ignored");
  assert.equal(main.quitCalls(), 2, "the successful library quit is allowed");
  resolveExit();
  assert.equal((await retry).ok, true);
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
