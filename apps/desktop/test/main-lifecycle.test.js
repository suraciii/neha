const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const { CLEANUP_TIMEOUT_MS, STATUS, createUpdater } = require("../src/updater");
const { hidesOnClose } = require("../src/lifecycle");
const createWindows = require("../src/windows");
const { fakeComputerChild, flush, loadMain: loadMainHarness } = require("./support/main-harness");

function loadMain(t, options) {
  const main = loadMainHarness(t, options);
  // Opening the Local Space resumes its Computer watcher. These tests exercise
  // the Space child and updater, so use a quiet watcher placeholder instead of
  // the driver/login poll, which would add services of its own.
  vm.runInContext(
    `
      watchForLocalLogin = () => {
        const controller = computerController("local");
        if (controller.watcher) return;
        controller.watcher = { abort() {} };
        markLocalServiceStarted();
      };
    `,
    main.context,
  );
  return main;
}

const QUIESCE_PROBE = path.join(__dirname, "support/quiesce-probe.js");

/** Runs one quiesce scenario behind a hard parent watchdog. */
function assertQuiesceProbe(scenario) {
  const result = spawnSync(process.execPath, [QUIESCE_PROBE, scenario], {
    encoding: "utf8",
    timeout: 5000,
  });
  assert.equal(result.error, undefined, `${scenario} probe exceeded its watchdog: ${result.error}`);
  assert.equal(result.status, 0, `${scenario} probe failed:\n${result.stdout}\n${result.stderr}`);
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
    clearTimeout(id) {
      tasks.delete(id);
    },
    setInterval(callback, delay) {
      const id = nextId++;
      tasks.set(id, { callback, at: now + delay, interval: delay });
      return id;
    },
    clearInterval(id) {
      tasks.delete(id);
    },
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

test("the Local Computer watcher uses the unified Host cookie", (t) => {
  const main = loadMain(t);
  assert.equal(
    vm.runInContext(`sessionCookieName("http://neha-abc.localhost:7337")`, main.context),
    "neha_host",
  );
  assert.throws(
    () => vm.runInContext(`sessionCookieName("https://neha.example")`, main.context),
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
    onReady: (callback) => {
      ready = callback;
    },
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
  vm.runInContext(
    `
    installUiProtocol = () => {};
    installTray = () => {};
    createWindow = () => {};
    registerIpc = () => {};
    installMenu = () => {};
    openSavedSpace = async () => { throw new Error("offline"); };
    showLauncher = async () => { __chooser = true; };
  `,
    main.context,
  );
  main.context.__chooser = false;
  await ready();
  chooser = main.context.__chooser;
  assert.equal(chooser, true);
  assert.ok(
    main.dialogs.some(
      (dialog) =>
        dialog.type === "warning" &&
        dialog.message ===
          "Old local data could not be archived. Neha will continue, but the Local Computer may need to be paired again." &&
        dialog.noLink === true &&
        dialog.buttons.length === 1,
    ),
  );
  assert.equal(
    main.dialogs.some(
      (dialog) => dialog.message.includes(space) || dialog.message.includes("permission denied"),
    ),
    false,
    "the dialog never shows the local path or the raw error",
  );
  assert.ok(
    main.logLines.some((line) => line.includes(space) && line.includes("permission denied")),
    "the log still records the path and the underlying error",
  );
  assert.equal(fs.readFileSync(path.join(space, "db", "neha.sqlite3"), "utf8"), "old record");
  assert.equal(fs.readFileSync(path.join(main.home, "computer", "computer.json"), "utf8"), "{}");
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
  vm.runInContext("startSpace = __startSpace; discoverOrigin = __discoverOrigin;", main.context);
  return {
    async start(delay) {
      closeDelay = delay;
      await vm.runInContext("ensureLocalSpace()", main.context);
      // The watcher has its own tests. This helper owns the Space child; stop
      // the watcher so fake timers and login polls do not outlive the test.
      vm.runInContext("stopController(computerController('local'))", main.context);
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
    succeed() {
      fails = false;
    },
  };
}

test("before-quit waits for the same in-flight cleanup instead of quitting early", async (t) => {
  const main = loadMain(t);
  let releaseDriver;
  let releaseSpace;
  const driver = new Promise((resolve) => {
    releaseDriver = resolve;
  });
  const space = new Promise((resolve) => {
    releaseSpace = resolve;
  });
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
    "driverTask = __driver; stopAllLocalComputers = __stopLocal; stopSpace = __stopSpace;",
    main.context,
  );

  const first = vm.runInContext("cleanup()", main.context);
  const second = vm.runInContext("cleanup()", main.context);
  assert.equal(first, second, "normal quit and install share one cleanup task");
  assert.equal(vm.runInContext("cleanupDone", main.context), false);

  let prevented = false;
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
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
    "stopAllLocalComputers = __stopLocal; stopSpace = __stopSpace; server = {};",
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
  main.context.__closeLocal = () => {
    closed += 1;
  };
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

  const url = await vm.runInContext("ensureLocalSpace()", main.context);
  assert.equal(starts, 1, "opening This computer starts a new server");
  assert.equal(url, "http://neha-abc.localhost:7337/");
  assert.equal(vm.runInContext("server !== undefined", main.context), true);
  assert.equal(vm.runInContext("cleanupDone", main.context), false);
});

test("Local Space restart waits for a timed-out cleanup to finish", async (t) => {
  const main = loadMain(t);
  let releaseCleanup;
  main.context.__cleanupGate = new Promise((resolve) => {
    releaseCleanup = resolve;
  });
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
  const opening = vm.runInContext("ensureLocalSpace()", main.context);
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
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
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
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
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
  assert.equal(
    vm.runInContext('computerController("local").watcher !== undefined', main.context),
    true,
  );

  clock.advance(1_000);
  assert.equal((await installing).ok, true);
  assert.equal(installerCalls, 1);
  assert.equal(servicesAtInstall, false, "the installer starts only after the new watcher stops");
  assert.equal(vm.runInContext('computerController("local").watcher', main.context), undefined);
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
  updater.__autoUpdater.quitAndInstall = () => {
    launches += 1;
  };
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
  const exited = new Promise((resolve) => {
    resolveExit = resolve;
  });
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

test("quiesce waits for a stopped pairing write before reporting done", async (t) => {
  const main = loadMain(t);
  let release;
  const settled = new Promise((resolve) => {
    release = resolve;
  });
  main.context.__settled = settled;
  vm.runInContext("pairingSessions.add({ done: __settled })", main.context);

  let finished = false;
  const running = vm.runInContext("quiesce()", main.context).then(() => {
    finished = true;
  });
  for (let attempt = 0; attempt < 20; attempt += 1) await flush();
  assert.equal(finished, false, "quiesce does not finish while a pairing write can still run");
  assert.equal(vm.runInContext("hasLocalServices()", main.context), true);

  release();
  vm.runInContext("pairingSessions.clear()", main.context);
  await running;
  assert.equal(finished, true);
  assert.equal(vm.runInContext("cleanupDone", main.context), true);
});

test("a first request that fails on its own is not reported as cancelled", {
  timeout: 10000,
}, async (t) => {
  const main = loadMain(t, {
    fetch: () =>
      Promise.reject(Object.assign(new Error("connect ECONNREFUSED"), { code: "ECONNREFUSED" })),
  });
  vm.runInContext("installDriver = () => {}", main.context);
  main.context.__origin = "https://b.example.com";
  main.context.__entry = {
    key: main.context.__origin,
    view: { webContents: { isDestroyed: () => true } },
    waiting: 0,
    lastUsed: 0,
    url: `${main.context.__origin}/`,
    origin: main.context.__origin,
    online: true,
  };
  vm.runInContext(
    "spaces.set(__entry.key, __entry); model = selection.withRemote(model, __entry.url);",
    main.context,
  );
  const started = vm.runInContext(
    `(() => {
      const controller = computerController("https://b.example.com");
      const origin = "https://b.example.com";
      const request = { key: origin, controller, origin,
        generation: controller.generation, cancelled: false };
      controller.pairingRequest = request;
      return beginLocalComputerPairing(controller, origin, request);
    })()`,
    main.context,
  );
  let failure = null;
  await started.catch((error) => {
    failure = error;
  });
  assert.notEqual(
    failure?.code,
    "PAIRING_ABORTED",
    "a network failure is reported as one, not as a User cancellation",
  );
  assert.equal(failure?.code, "ECONNREFUSED");
  assert.equal(vm.runInContext("pairingSessions.size", main.context), 0);
});

test("quiesce aborts a pairing that is still on its first request", {
  timeout: 10000,
}, async (t) => {
  const main = loadMain(t, {
    fetch: (url, options) =>
      new Promise((resolve, reject) => {
        options?.signal?.addEventListener("abort", () => reject(new Error("aborted")));
      }),
  });
  vm.runInContext("installDriver = () => {}", main.context);
  main.context.__origin = "https://a.example.com";
  main.context.__entry = {
    key: main.context.__origin,
    view: { webContents: { isDestroyed: () => true } },
    waiting: 0,
    lastUsed: 0,
    url: `${main.context.__origin}/`,
    origin: main.context.__origin,
    online: true,
  };
  vm.runInContext(
    "spaces.set(__entry.key, __entry); model = selection.withRemote(model, __entry.url);",
    main.context,
  );
  const started = vm.runInContext(
    `(() => {
      const controller = computerController("https://a.example.com");
      const origin = "https://a.example.com";
      const request = { key: origin, controller, origin,
        generation: controller.generation, cancelled: false };
      controller.pairingRequest = request;
      return beginLocalComputerPairing(controller, origin, request);
    })()`,
    main.context,
  );
  let failure = null;
  const settled = started.catch((error) => {
    failure = error;
  });
  // Let the session register and issue its POST.
  for (let attempt = 0; attempt < 5; attempt += 1) await flush();
  assert.equal(vm.runInContext("pairingSessions.size", main.context), 1);
  assert.ok(vm.runInContext("hasLocalServices()", main.context), "the POST counts as a service");

  // Before this change the session had no `done` yet, so cleanup counted a
  // service it could not wait for and quiesce gave up with an error.
  await vm.runInContext("quiesce()", main.context);
  await settled;
  // A User's Stop is a cancellation: the page can retry instead of seeing a
  // failure report for a request it stopped itself.
  assert.equal(failure?.code, "PAIRING_ABORTED");
  assert.equal(vm.runInContext("pairingSessions.size", main.context), 0);
  assert.equal(vm.runInContext("cleanupDone", main.context), true);
});

test("a Local Computer spawn error clears its handle so quiesce converges", {
  timeout: 10000,
}, () => {
  assertQuiesceProbe("spawn-error");
});

test("quiesce waits out an exit-before-close Local Computer without starving timers", {
  timeout: 10000,
}, () => {
  assertQuiesceProbe("exit-before-close");
});

test("before-quit waits for a stopped Local Computer's pending close", { timeout: 10000 }, () => {
  assertQuiesceProbe("before-quit");
});

test("a failed cleanup cancels the quit and allows a retry", { timeout: 10000 }, async (t) => {
  const main = loadMain(t);
  main.context.__failingStop = async () => {
    throw new Error("the daemon did not stop");
  };
  vm.runInContext("stopAllLocalComputers = __failingStop;", main.context);

  let prevented = false;
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  for (let attempt = 0; attempt < 50; attempt += 1) await flush();

  assert.equal(main.quitCalls(), 0, "a failed cleanup does not quit");
  assert.equal(vm.runInContext("quitting", main.context), false);
  assert.equal(vm.runInContext("userQuitting", main.context), false);
  assert.equal(main.errors.length, 1, "the User sees why the quit was cancelled");
  assert.match(main.errors[0].title, /did not quit/i);

  main.context.__stopOk = async () => {};
  vm.runInContext("stopAllLocalComputers = __stopOk;", main.context);
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  for (let attempt = 0; attempt < 50 && main.quitCalls() === 0; attempt += 1) await flush();
  assert.equal(main.quitCalls(), 1, "a retry after cleanup succeeds");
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

test("a Beta offered by the shell has a menu download and a manual prompt", async (t) => {
  const main = loadMain(t);
  let downloads = 0;
  let dismissed = 0;
  const state = {
    status: "available",
    currentVersion: "2026.11.0",
    availableVersion: "2026.12.0-beta.1",
    progress: 0,
    dismissedVersion: null,
    receiveBeta: true,
    manual: false,
    error: null,
    releaseUrl: "https://github.com/suraciii/neha/releases/tag/v2026.12.0-beta.1",
    supported: true,
    reason: null,
  };
  main.context.__updater = {
    getState: () => state,
    check: async () => ({ ok: true, status: "available" }),
    download: async () => {
      downloads += 1;
      return { ok: true };
    },
    dismiss: () => {
      dismissed += 1;
    },
    openReleaseNotes: async () => {},
    install: async () => ({ ok: true }),
    stop() {},
    consumeLibraryQuit() {
      return { fromLibrary: false, failed: false };
    },
  };
  vm.runInContext("desktopUpdater = __updater; installMenu();", main.context);

  const available = main.menu().find((item) => item.label === "Update Available");
  assert.ok(available, "an available Beta gets a top-level menu");
  assert.equal(available.submenu[0].label, "Download Update to v2026.12.0-beta.1");
  available.submenu[0].click();
  await flush();
  assert.equal(downloads, 1);

  // A manual check must offer the download instead of saying nothing.
  main.setDialogResponse(0);
  await vm.runInContext("checkForUpdateFromMenu()", main.context);
  const dialog = main.dialogs.at(-1);
  assert.equal(dialog.buttons[0], "Not now");
  assert.equal(dialog.buttons[1], "Download Update");
  assert.equal(dialog.cancelId, 0);
  assert.equal(dialog.defaultId, 1);
  assert.equal(dialog.noLink, true);
  assert.match(dialog.message, /Beta/);
  assert.match(dialog.detail, /neha deployment backup/);
  assert.equal(dismissed, 1);
});

test("native update failures log the cause and show calm copy", async (t) => {
  const main = loadMain(t);
  const secret = "EACCES: permission denied, open '/home/ada/.config/neha/update.yml'";
  main.context.__failingUpdater = {
    check: async () => ({ ok: false, error: secret }),
    openReleaseNotes: async () => {
      throw new Error(secret);
    },
    install: async () => ({ ok: false, error: secret }),
    download: async () => ({ ok: false, error: secret }),
  };
  vm.runInContext("desktopUpdater = __failingUpdater", main.context);

  await vm.runInContext("checkForUpdateFromMenu()", main.context);
  assert.equal(main.errors.at(-1).title, "Neha update failed");
  assert.equal(main.errors.at(-1).message, "The update could not be completed. Try again.");

  await vm.runInContext("openReleaseNotesFromMenu()", main.context);
  assert.equal(main.errors.at(-1).title, "Release notes could not be opened");
  assert.equal(main.errors.at(-1).message, "Release notes could not be opened. Try again.");

  await vm.runInContext("installUpdateFromMenu()", main.context);
  assert.equal(main.errors.at(-1).title, "Neha update failed");

  await vm.runInContext("downloadUpdateFromMenu()", main.context);
  assert.equal(main.errors.at(-1).title, "Neha update failed");

  assert.equal(
    main.errors.some(
      (error) => error.message.includes("EACCES") || error.message.includes("/home/ada"),
    ),
    false,
    "no native dialog shows the log path or the raw error",
  );
  assert.ok(
    main.logLines.some((line) => line.includes("EACCES") && line.includes("update.yml")),
    "the log keeps the underlying failure",
  );
});

function closeMainWindow({ platform, quitOnClose, quitting = false, capture = false }) {
  class BrowserWindow extends EventEmitter {
    constructor() {
      super();
      this.hidden = false;
      this.destroyed = false;
    }
    hide() {
      this.hidden = true;
    }
    isDestroyed() {
      return this.destroyed;
    }
  }
  const ctx = {
    REPO_ROOT: "/repo",
    mainWindow: null,
    quitting,
    model: { quitOnClose },
    installMenu() {},
    refreshSystemLocale() {},
    layout() {},
  };
  const electron = {
    BrowserWindow,
    WebContentsView: class {},
    app: { isPackaged: false },
    protocol: {},
    session: {
      defaultSession: {
        setPermissionRequestHandler() {},
        setPermissionCheckHandler() {},
      },
    },
    shell: {},
  };
  const windows = createWindows({
    ctx,
    electron,
    lib: {
      URL,
      hidesOnClose,
      logs: { redactUrl: String },
      parseSpaceTitle: () => null,
      path,
      process: {
        platform,
        env: capture ? { NEHA_DESKTOP_CAPTURE: "/tmp/capture.png" } : {},
      },
      selection: {},
      send() {},
      spaceKey() {},
    },
  });
  windows.createWindow();
  const win = ctx.mainWindow;
  let prevented = false;
  win.emit("close", {
    preventDefault: () => {
      prevented = true;
    },
  });
  return { prevented, hidden: win.hidden };
}

test("closing the window hides it on macOS and Windows until Quit on close wins", () => {
  for (const platform of ["darwin", "win32"]) {
    for (const quitOnClose of [undefined, false]) {
      const closed = closeMainWindow({ platform, quitOnClose });
      assert.equal(
        closed.prevented,
        true,
        `${platform} ${String(quitOnClose)} keeps the window hidden instead of quitting`,
      );
      assert.equal(closed.hidden, true, `${platform} ${String(quitOnClose)} hides the window`);
    }
    const quit = closeMainWindow({ platform, quitOnClose: true });
    assert.equal(quit.prevented, false, `${platform} Quit on close lets the window close`);
    assert.equal(quit.hidden, false);
  }
  for (const quitOnClose of [undefined, false, true]) {
    const linux = closeMainWindow({ platform: "linux", quitOnClose });
    assert.equal(linux.prevented, false, "Linux always closes its window");
    assert.equal(linux.hidden, false);
  }
  assert.equal(
    closeMainWindow({ platform: "win32", quitOnClose: false, quitting: true }).prevented,
    false,
  );
  assert.equal(
    closeMainWindow({ platform: "win32", quitOnClose: false, capture: true }).prevented,
    false,
  );
});

test("window-all-closed keeps macOS and Windows running until Quit on close wins", async (t) => {
  for (const platform of ["darwin", "win32"]) {
    for (const quitOnClose of [undefined, false]) {
      const main = loadMain(t);
      main.context.process.platform = platform;
      vm.runInContext(
        `model = selection.setQuitOnClose(model, ${quitOnClose === true})`,
        main.context,
      );
      main.handlers.get("window-all-closed")();
      await flush();
      assert.equal(main.quitCalls(), 0, `${platform} keeps running after its last window closes`);
      assert.equal(vm.runInContext("quitting", main.context), false);
    }
  }
  for (const platform of ["darwin", "win32"]) {
    const main = loadMain(t);
    main.context.process.platform = platform;
    vm.runInContext("model = selection.setQuitOnClose(model, true)", main.context);
    main.handlers.get("window-all-closed")();
    for (let attempt = 0; attempt < 50 && main.quitCalls() === 0; attempt += 1) await flush();
    assert.equal(
      main.quitCalls(),
      1,
      `${platform} quits with its last window when Quit on close is on`,
    );
  }
  const linux = loadMain(t);
  linux.context.process.platform = "linux";
  linux.handlers.get("window-all-closed")();
  for (let attempt = 0; attempt < 50 && linux.quitCalls() === 0; attempt += 1) await flush();
  assert.equal(linux.quitCalls(), 1, "Linux quits with its last window");
});

test("the keep-running notice marker is saved once in the desktop model", (t) => {
  const main = loadMain(t);
  assert.equal(vm.runInContext("markKeepRunningNoticeSeen()", main.context), true);
  assert.equal(vm.runInContext("model.keepRunningNoticeSeen", main.context), true);
  assert.equal(
    vm.runInContext("markKeepRunningNoticeSeen()", main.context),
    false,
    "a second close never spends the marker again",
  );
  const saved = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(saved.keepRunningNoticeSeen, true);
  assert.equal(vm.runInContext("model.keepRunningNoticeSeen", main.context), true);
});

test("startup resumes saved paired remote Spaces after the saved Space opens", async (t) => {
  let ready;
  const main = loadMain(t, {
    onReady: (callback) => {
      ready = callback;
    },
    modules: {
      "./updater": {
        createDesktopUpdater: () => ({ subscribe() {}, start() {}, stop() {} }),
      },
    },
  });
  vm.runInContext(
    `
      installUiProtocol = () => {};
      installTray = () => {};
      createWindow = () => {};
      registerIpc = () => {};
      installMenu = () => {};
      openSavedSpace = async () => { __opened = true; };
      startSavedComputerControllers = () => { __startedAfterOpen = __opened === true; };
    `,
    main.context,
  );
  await ready();
  assert.equal(
    vm.runInContext("__startedAfterOpen", main.context),
    true,
    "every saved paired remote Space starts after the saved Space is resolved",
  );
});
