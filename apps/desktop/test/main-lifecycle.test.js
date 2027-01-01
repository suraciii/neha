const assert = require("node:assert/strict");
const { spawn, spawnSync } = require("node:child_process");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { CLEANUP_TIMEOUT_MS, STATUS, createUpdater } = require("../src/updater");
const { hidesOnClose } = require("../src/lifecycle");
const selection = require("../src/selection");
const createWindows = require("../src/windows");
const { createRecordingTray, createTestShell, flush } = require("./support/shell-harness");

function createLifecycleShell(t, options) {
  const main = createTestShell(t, options);
  // Opening the Local Space resumes its Computer watcher. These tests exercise
  // the Space child and updater, so use a quiet watcher placeholder instead of
  // the driver/login poll, which would add services of its own.
  main.ctx.watchForLocalLogin = () => {
    const controller = main.ctx.computerController("local");
    if (controller.watcher) return;
    controller.watcher = { abort() {} };
    main.ctx.markLocalServiceStarted();
  };
  return main;
}

const QUIESCE_PROBE = path.join(__dirname, "support/quiesce-probe.js");

/** Runs one quiesce scenario behind a hard parent watchdog. */
function assertQuiesceProbe(scenario) {
  const result = spawnSync(process.execPath, [QUIESCE_PROBE, scenario], {
    encoding: "utf8",
    timeout: 15_000,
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
    now() {
      return now;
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
  const main = createLifecycleShell(t);
  assert.equal(main.ctx.sessionCookieName("http://neha-abc.localhost:7337"), "neha_host");
  assert.throws(
    () => main.ctx.sessionCookieName("https://neha.example"),
    /not a local Space origin/,
  );
});

function fakeChild(clock, closeDelay) {
  const child = new EventEmitter();
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.signals = [];
  child.kill = (signal = "SIGTERM") => {
    child.signals.push(signal);
    if (child.killed) return;
    child.killed = true;
    clock.setTimeout(() => {
      child.exitCode = 0;
      child.emit("close", 0, null);
    }, closeDelay);
  };
  return child;
}

function fakeDrainChild(clock, closeDelay) {
  const child = new EventEmitter();
  child.pid = 4242;
  child.exitCode = null;
  child.signalCode = null;
  child.killed = false;
  child.signals = [];
  child.stdin = {
    ended: false,
    end() {
      this.ended = true;
      clock.setTimeout(() => {
        child.exitCode = 0;
        child.emit("close", 0, null);
      }, closeDelay);
    },
  };
  child.kill = (signal = "SIGTERM") => {
    child.signals.push(signal);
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
  let serverChild;
  main.ctx.startSpace = () => {
    const child = fakeChild(clock, closeDelay);
    serverChild = child;
    main.ctx.server = child;
    return Promise.resolve({
      child,
      listening: "http://127.0.0.1:7337",
      invite: null,
      browser: null,
    });
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7337";
  return {
    async start(delay) {
      closeDelay = delay;
      await main.ctx.ensureLocalSpace();
      // The watcher has its own tests. This helper owns the Space child; stop
      // the watcher so fake timers and login polls do not outlive the test.
      await main.ctx.stopController(main.ctx.computerController("local"));
      return serverChild;
    },
  };
}

function createPickerLifecycleShell(t, clock, spawnPicker) {
  const overlayWindows = [];
  class FakeOverlayWindow {
    constructor() {
      this.destroyed = false;
      this.webContents = {
        isDestroyed: () => this.destroyed,
        on: () => {},
        send: () => {},
        setWindowOpenHandler: () => {},
      };
      overlayWindows.push(this);
    }
    on() {}
    isDestroyed() {
      return this.destroyed;
    }
    destroy() {
      this.destroyed = true;
    }
    loadURL() {
      return Promise.resolve();
    }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    setContentProtection() {}
    showInactive() {}
    hide() {}
  }
  const main = createLifecycleShell(t, {
    platform: "darwin",
    BrowserWindow: FakeOverlayWindow,
    electron: {
      screen: {
        getAllDisplays: () => [{ id: 1, bounds: { x: 0, y: 0, width: 1440, height: 900 } }],
      },
    },
    timers: clock,
    childProcess: {
      spawn: (command, args, options) =>
        Array.isArray(args) && args.includes("pick-desktop")
          ? spawnPicker()
          : spawn(command, args, options),
    },
  });
  main.ctx.model = selection.setCompanion(main.ctx.model, { enabled: true });
  main.ctx.handleCompanionAction({ type: "pickerStart" });
  return { main, overlayWindows };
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
    quiesce: () => main.ctx.quiesce(main.ctx.SPACE_UPDATE_STOP_TIMEOUT_MS),
    getQuitState: () => ({
      quitting: main.ctx.quitting,
      cleanupDone: main.ctx.cleanupDone,
      userQuitting: main.ctx.userQuitting,
    }),
    setQuitState: (next) => {
      main.ctx.quitting = next.quitting;
      main.ctx.cleanupDone = next.cleanupDone;
    },
    onInstallAborted: () => main.ctx.recoverLocalSpaceAfterAbortedInstall(),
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
  const main = createLifecycleShell(t);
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
  main.ctx.driverTask = driver;
  main.ctx.stopAllLocalComputers = () => {
    localStops += 1;
    return Promise.resolve();
  };
  main.ctx.stopSpace = () => {
    spaceStops += 1;
    return space;
  };

  const first = main.ctx.cleanup();
  const second = main.ctx.cleanup();
  assert.equal(first, second, "normal quit and install share one cleanup task");
  assert.equal(main.ctx.cleanupDone, false);

  let prevented = false;
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  assert.equal(main.ctx.userQuitting, true);
  assert.equal(main.quitCalls(), 0);

  releaseDriver();
  await flush();
  assert.equal(spaceStops, 1);
  assert.equal(main.quitCalls(), 0, "quit still waits for the Local Space to stop");

  releaseSpace();
  await first;
  await flush();
  assert.equal(localStops, 1);
  assert.equal(main.ctx.cleanupDone, true);
  assert.equal(main.quitCalls(), 1, "quit happens only after cleanup completes");
});

test("an aborted install makes a stopped Local Space startable again", async (t) => {
  const main = createLifecycleShell(t);
  main.ctx.stopAllLocalComputers = async () => {};
  main.ctx.stopSpace = async () => {
    main.ctx.server = undefined;
  };
  main.ctx.server = {};
  await main.ctx.cleanup();

  let starts = 0;
  let closed = 0;
  main.ctx.startSpace = async () => {
    starts += 1;
    main.ctx.server = {};
    return { child: {}, listening: "http://127.0.0.1:7337", invite: null, browser: null };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7337";
  main.ctx.localUrl = "http://old.localhost:7337/";
  main.ctx.localOrigin = "http://old.localhost:7337";
  main.ctx.localListening = "http://127.0.0.1:7337";
  main.ctx.spaces.set("local", {
    key: "local",
    view: {
      webContents: {
        close() {
          closed += 1;
        },
      },
    },
  });
  main.ctx.activeKey = "local";
  main.ctx.recoverLocalSpaceAfterAbortedInstall();

  assert.equal(starts, 0);
  assert.equal(closed, 1);
  assert.equal(main.ctx.localUrl, null);
  assert.equal(main.ctx.localOrigin, null);
  assert.equal(main.ctx.localListening, null);
  assert.equal(main.ctx.spaces.has("local"), false);
  assert.equal(main.ctx.activeKey, null);
  assert.equal(main.ctx.cleanupDone, false);

  const url = await main.ctx.ensureLocalSpace();
  assert.equal(starts, 1, "opening This computer starts a new server");
  assert.equal(url, "http://neha-abc.localhost:7337/");
  assert.equal(main.ctx.server !== undefined, true);
  assert.equal(main.ctx.cleanupDone, false);
});

test("Local Space restart waits for a timed-out cleanup to finish", async (t) => {
  const main = createLifecycleShell(t);
  let releaseCleanup;
  main.ctx.cleanupTask = new Promise((resolve) => {
    releaseCleanup = resolve;
  });
  let starts = 0;
  main.ctx.startSpace = async () => {
    starts += 1;
    return { child: {}, listening: "http://127.0.0.1:7337", invite: null, browser: null };
  };
  main.ctx.discoverOrigin = async () => "http://neha-abc.localhost:7337";
  main.ctx.recoverLocalSpaceAfterAbortedInstall();

  const opening = main.ctx.ensureLocalSpace();
  await flush();
  assert.equal(starts, 0, "the old server may still hold the database lock");
  releaseCleanup();
  await opening;
  assert.equal(starts, 1);
});

test("a late cleanup completion cannot mark a restarted Local Space as cleaned", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const first = await local.start(20_000);
  assert.equal(main.ctx.cleanupDone, false);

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
  assert.equal(main.ctx.cleanupDone, false);
  assert.equal(main.ctx.localUrl, null);

  // The original cleanup finishes naturally after the updater already timed out.
  clock.advance(5_000);
  await flush();
  assert.equal(first.exitCode, 0);
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.cleanupDone, false);

  const second = await local.start(1_000);
  assert.equal(main.ctx.cleanupDone, false);
  const db = path.join(main.home, "space", "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  failBackup = true;
  const secondInstall = updater.install({ confirmed: true });
  await flush();
  assert.equal(second.killed, true, "the next install must not skip cleanup");
  clock.advance(1_000);
  assert.equal((await secondInstall).reason, "backup-failed");
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.cleanupDone, false);

  const third = await local.start(1_000);
  assert.equal(main.ctx.cleanupDone, false);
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
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.cleanupDone, true);
  assert.equal(main.quitCalls(), 1, "quit happens after the restarted service stops");
});

test("an update waits past the quit stop timeout for a draining Local Space", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, { timers: clock });
  assert.equal(main.ctx.SPACE_STOP_TIMEOUT_MS, 5_000);
  assert.equal(main.ctx.SPACE_UPDATE_STOP_TIMEOUT_MS, 30_000);
  const local = localSpaceStarter(main, clock);
  const child = await local.start(12_000);
  const updater = readyUpdater(main, clock, main.home, { waitForInstallExit: async () => {} });
  t.after(() => updater.dispose());
  await updater.check({ manual: true });
  let launches = 0;
  updater.__autoUpdater.quitAndInstall = () => {
    launches += 1;
  };

  const installing = updater.install({ confirmed: true });
  await flush();
  assert.equal(child.killed, true, "the update sends SIGTERM first");
  clock.advance(5_000);
  await flush();
  assert.deepEqual(
    child.signals,
    ["SIGTERM"],
    "the update does not SIGKILL the Space at the quit stop timeout",
  );
  assert.equal(main.ctx.cleanupDone, false);

  clock.advance(7_000);
  await flush();
  await flush();
  assert.equal((await installing).ok, true);
  assert.equal(launches, 1);
  assert.deepEqual(child.signals, ["SIGTERM"], "the draining Space exited before any SIGKILL");
});

test("a user quit still stops a Local Space after five seconds", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(12_000);
  let prevented = false;
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  await flush();
  assert.equal(child.killed, true);
  assert.deepEqual(child.signals, ["SIGTERM"]);
  clock.advance(5_000);
  await flush();
  assert.ok(child.signals.includes("SIGKILL"), "a user quit kills after five seconds");
  clock.advance(1_000);
  await flush();
  await flush();
  assert.equal(main.ctx.cleanupDone, true);
  assert.equal(main.quitCalls(), 1);
});

test("a longer update request extends an ordinary stop already in flight", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, {
    timers: clock,
    lib: { Date: { now: () => clock.now() } },
  });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(20_000);

  const short = main.ctx.quiesce(5_000);
  await flush();
  assert.deepEqual(child.signals, ["SIGTERM"]);
  clock.advance(1_000);
  const update = main.ctx.quiesce(main.ctx.SPACE_UPDATE_STOP_TIMEOUT_MS);
  await flush();

  clock.advance(4_000);
  await flush();
  assert.deepEqual(child.signals, ["SIGTERM"], "the old 5s deadline does not force-kill");
  assert.equal(main.ctx.cleanupDone, false);

  clock.advance(15_000);
  await flush();
  await flush();
  await Promise.all([short, update]);
  assert.deepEqual(child.signals, ["SIGTERM"], "the draining Space exits before any force-kill");
  assert.equal(main.ctx.cleanupDone, true);
});

test("a user quit shortens an update cleanup already waiting for thirty seconds", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, {
    timers: clock,
    lib: { Date: { now: () => clock.now() } },
  });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(60_000);

  const update = main.ctx.quiesce(main.ctx.SPACE_UPDATE_STOP_TIMEOUT_MS);
  await flush();
  assert.deepEqual(child.signals, ["SIGTERM"]);
  clock.advance(1_000);
  let prevented = false;
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  await flush();

  clock.advance(4_000);
  await flush();
  assert.deepEqual(child.signals, ["SIGTERM"], "user quit does not inherit the update's 30s");
  assert.equal(main.quitCalls(), 0);

  clock.advance(1_000);
  await flush();
  assert.ok(child.signals.includes("SIGKILL"), "user quit force-kills at its own 5s deadline");
  clock.advance(1_000);
  await flush();
  await flush();
  await update;
  assert.equal(main.ctx.cleanupDone, true);
  assert.equal(main.quitCalls(), 1);
});

test("a no-argument stopSpace join leaves an in-flight update deadline at thirty seconds", async (t) => {
  const clock = fakeClock();
  const taskkills = [];
  const main = createLifecycleShell(t, {
    platform: "win32",
    timers: clock,
    lib: {
      Date: { now: () => clock.now() },
      spawnSync: (command, args) => {
        taskkills.push([command, ...args]);
        return { status: 0, stdout: "", stderr: "" };
      },
    },
  });
  const child = fakeDrainChild(clock, 60_000);
  main.ctx.server = child;

  const update = main.ctx.stopSpace(main.ctx.SPACE_UPDATE_STOP_TIMEOUT_MS);
  await flush();
  clock.advance(1_000);
  const joined = main.ctx.stopSpace();
  assert.equal(joined, update, "the joining caller shares the in-flight task");
  await flush();
  clock.advance(4_000);
  await flush();
  assert.deepEqual(taskkills, [], "the no-argument join does not shorten to 5s");
  clock.advance(1_000);
  await flush();
  assert.deepEqual(taskkills, [], "t=6s still waits for the 30s update deadline");
  clock.advance(24_000);
  await flush();
  assert.deepEqual(taskkills, [["taskkill", "/PID", "4242", "/T", "/F"]]);
  clock.advance(1_000);
  await flush();
  await Promise.all([update, joined]);
  assert.equal(main.ctx.server, undefined);
});

test("a Windows update drains through stdin and force-kills only at its deadline", async (t) => {
  const clock = fakeClock();
  const taskkills = [];
  const main = createLifecycleShell(t, {
    platform: "win32",
    timers: clock,
    lib: {
      Date: { now: () => clock.now() },
      spawnSync: (command, args) => {
        taskkills.push([command, ...args]);
        return { status: 0, stdout: "", stderr: "" };
      },
    },
  });
  const child = fakeDrainChild(clock, 20_000);
  main.ctx.server = child;

  const stopping = main.ctx.stopSpace(main.ctx.SPACE_UPDATE_STOP_TIMEOUT_MS);
  await flush();
  assert.equal(child.stdin.ended, true, "Windows closes the Space's stdin first");
  assert.deepEqual(taskkills, []);
  clock.advance(5_000);
  await flush();
  assert.deepEqual(taskkills, [], "the update does not force-kill at the 5s quit timeout");
  clock.advance(15_000);
  await flush();
  await stopping;
  assert.deepEqual(taskkills, [], "the Space drained and exited before the 30s deadline");
  assert.equal(main.ctx.server, undefined);
});

test("a Windows stop force-kills only after its requested deadline", async (t) => {
  for (const [name, timeoutMs, killAt] of [
    ["update", 30_000, 30_000],
    ["quit", undefined, 5_000],
  ]) {
    const clock = fakeClock();
    const taskkills = [];
    const main = createLifecycleShell(t, {
      platform: "win32",
      timers: clock,
      lib: {
        Date: { now: () => clock.now() },
        spawnSync: (command, args) => {
          taskkills.push([command, ...args]);
          return { status: 0, stdout: "", stderr: "" };
        },
      },
    });
    const child = fakeDrainChild(clock, 60_000);
    main.ctx.server = child;
    const stopping = main.ctx.stopSpace(timeoutMs);
    await flush();
    clock.advance(killAt - 1);
    await flush();
    assert.deepEqual(taskkills, [], `${name} must not force-kill before its deadline`);
    clock.advance(1);
    await flush();
    assert.deepEqual(
      taskkills,
      [["taskkill", "/PID", "4242", "/T", "/F"]],
      `${name} force-kills the tree at its deadline`,
    );
    clock.advance(1_000);
    await flush();
    await stopping;
  }
});

test("an immediate quit after an install timeout waits for the real late cleanup", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(45_000);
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
  assert.equal(main.ctx.server, undefined);
  assert.equal(main.ctx.cleanupDone, true);
  assert.equal(main.quitCalls(), 1);
});

test("installation quiesces a Local Computer that starts during cleanup", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, { timers: clock });
  const local = localSpaceStarter(main, clock);
  const child = await local.start(1_000);
  main.electron.session.defaultSession.cookies = { get: async () => [] };
  main.ctx.model.local = { localComputer: true };
  main.ctx.localOrigin = "http://neha-abc.localhost:7337";
  main.ctx.localListening = "http://127.0.0.1:7337";
  main.ctx.installDriver = () => {};

  const updater = readyUpdater(main, clock, main.home, { waitForInstallExit: async () => {} });
  t.after(() => updater.dispose());
  await updater.check({ manual: true });
  let installerCalls = 0;
  let servicesAtInstall;
  updater.__autoUpdater.quitAndInstall = () => {
    installerCalls += 1;
    servicesAtInstall = main.ctx.hasLocalServices();
  };

  const installing = updater.install({ confirmed: true });
  await flush();
  assert.equal(child.killed, true);
  main.ctx.resumeLocalComputer();
  assert.equal(main.ctx.computerController("local").watcher !== undefined, true);

  clock.advance(1_000);
  assert.equal((await installing).ok, true);
  assert.equal(installerCalls, 1);
  assert.equal(servicesAtInstall, false, "the installer starts only after the new watcher stops");
  assert.equal(main.ctx.computerController("local").watcher, undefined);
  assert.equal(main.ctx.cleanupDone, true);
});

test("a missing installer clears its task and a fresh install launches once", async (t) => {
  const clock = fakeClock();
  const main = createLifecycleShell(t, { timers: clock });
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
  assert.equal(main.ctx.server, child);
  assert.equal(main.ctx.quitting, false);
  assert.equal(main.ctx.cleanupDone, false);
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
  const main = createLifecycleShell(t, { timers: clock });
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
  main.ctx.desktopUpdater = updater;
  await updater.check({ manual: true });

  const failed = await updater.install({ confirmed: true });
  await flush();
  assert.equal(failed.ok, false);
  assert.equal(failed.error, "spawn EPERM");
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(nsis.autoUpdater.quitAndInstallCalled, false, "the failed install latch is reset");
  assert.equal(main.quitCalls(), 0, "the library's late quit must not close the recovered app");
  assert.equal(main.ctx.quitting, false);

  main.electron.app.quit();
  await flush();
  assert.equal(main.quitCalls(), 1, "a real user quit still exits");

  // The mock app does not actually terminate. Reset only its quit flags to
  // exercise the retry path in the same main-process instance.
  main.ctx.quitting = false;
  main.ctx.userQuitting = false;
  main.ctx.cleanupDone = false;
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

test("quiesce stops the companion Picker helper and waits for its exit", async (t) => {
  const clock = fakeClock();
  const pickerChild = fakeChild(clock, 0);
  const { main, overlayWindows } = createPickerLifecycleShell(t, clock, () => pickerChild);
  assert.equal(main.ctx.pickerHelperAlive(), true);
  assert.equal(main.ctx.hasLocalServices(), true, "a live pick-desktop helper is a local service");
  assert.equal(overlayWindows.length, 1);

  const quiescing = main.ctx.quiesce();
  await flush();
  clock.advance(400);
  await quiescing;
  assert.equal(pickerChild.killed, true);
  assert.equal(main.ctx.pickerHelperAlive(), false);
  assert.equal(main.ctx.hasLocalServices(), false);
  assert.equal(main.ctx.cleanupDone, true);
  assert.equal(overlayWindows[0].destroyed, true);
});

test("fail forcibly tears down the companion and every live Picker helper", (t) => {
  const clock = fakeClock();
  const first = fakeChild(clock, 0);
  const second = fakeChild(clock, 0);
  const queue = [first, second];
  const { main, overlayWindows } = createPickerLifecycleShell(
    t,
    clock,
    () => queue.shift() ?? fakeChild(clock, 0),
  );

  // Stop the first helper but leave it exiting, then start a second one.
  main.ctx.handleCompanionAction({ type: "pickerCancel" });
  main.ctx.handleCompanionAction({ type: "pickerStart" });
  assert.equal(main.ctx.pickerHelperAlive(), true);
  assert.equal(first.killed, false);

  main.ctx.fail(new Error("boom"));
  assert.equal(first.killed, true, "fail kills a helper that is already exiting");
  assert.equal(second.killed, true, "fail kills the current helper");
  assert.equal(overlayWindows[0].destroyed, true, "companion windows are destroyed synchronously");
  clock.advance(0);
  assert.equal(main.ctx.pickerHelperAlive(), false);
  assert.equal(main.ctx.hasLocalServices(), false);
});

test("quit waits for a Local Space restore even after services stopped", async (t) => {
  const main = createLifecycleShell(t);
  main.ctx.cleanupDone = true;
  const { promise, resolve } = Promise.withResolvers();
  main.ctx.localSpaceRestoreTask = promise;
  let prevented = 0;
  const quit = () => main.handlers.get("before-quit")({ preventDefault: () => prevented++ });
  quit();
  await flush();
  quit();
  assert.equal(prevented, 2);
  assert.equal(main.quitCalls(), 0);

  main.ctx.localSpaceRestoreTask = null;
  resolve();
  await flush();
  assert.equal(main.quitCalls(), 1);
});

test("quiesce waits for a stopped pairing write before reporting done", async (t) => {
  const main = createLifecycleShell(t);
  let release;
  const settled = new Promise((resolve) => {
    release = resolve;
  });
  main.ctx.pairingSessions.add({ done: settled });

  let finished = false;
  const running = main.ctx.quiesce().then(() => {
    finished = true;
  });
  for (let attempt = 0; attempt < 20; attempt += 1) await flush();
  assert.equal(finished, false, "quiesce does not finish while a pairing write can still run");
  assert.equal(main.ctx.hasLocalServices(), true);

  release();
  main.ctx.pairingSessions.clear();
  await running;
  assert.equal(finished, true);
  assert.equal(main.ctx.cleanupDone, true);
});

test("a first request that fails on its own is not reported as cancelled", {
  timeout: 10000,
}, async (t) => {
  const main = createLifecycleShell(t, {
    fetch: () =>
      Promise.reject(Object.assign(new Error("connect ECONNREFUSED"), { code: "ECONNREFUSED" })),
  });
  const origin = "https://b.example.com";
  const entry = {
    key: origin,
    view: { webContents: { isDestroyed: () => true } },
    waiting: 0,
    lastUsed: 0,
    url: `${origin}/`,
    origin,
    online: true,
  };
  main.ctx.spaces.set(entry.key, entry);
  main.ctx.model = selection.withRemote(main.ctx.model, entry.url);

  const controller = main.ctx.computerController(origin);
  const request = {
    key: origin,
    controller,
    origin,
    generation: controller.generation,
    cancelled: false,
  };
  controller.pairingRequest = request;
  let failure = null;
  await main.ctx.beginLocalComputerPairing(controller, origin, request).catch((error) => {
    failure = error;
  });
  assert.notEqual(
    failure?.code,
    "PAIRING_ABORTED",
    "a network failure is reported as one, not as a User cancellation",
  );
  assert.equal(failure?.code, "ECONNREFUSED");
  assert.equal(main.ctx.pairingSessions.size, 0);
});

test("quiesce aborts a pairing that is still on its first request", {
  timeout: 10000,
}, async (t) => {
  const main = createLifecycleShell(t, {
    fetch: (_url, options) =>
      new Promise((_resolve, reject) => {
        options?.signal?.addEventListener("abort", () => reject(new Error("aborted")));
      }),
  });
  const origin = "https://a.example.com";
  const entry = {
    key: origin,
    view: { webContents: { isDestroyed: () => true } },
    waiting: 0,
    lastUsed: 0,
    url: `${origin}/`,
    origin,
    online: true,
  };
  main.ctx.spaces.set(entry.key, entry);
  main.ctx.model = selection.withRemote(main.ctx.model, entry.url);

  const controller = main.ctx.computerController(origin);
  const request = {
    key: origin,
    controller,
    origin,
    generation: controller.generation,
    cancelled: false,
  };
  controller.pairingRequest = request;
  let failure = null;
  const settled = main.ctx.beginLocalComputerPairing(controller, origin, request).catch((error) => {
    failure = error;
  });
  // Let the session register and issue its POST.
  for (let attempt = 0; attempt < 5; attempt += 1) await flush();
  assert.equal(main.ctx.pairingSessions.size, 1);
  assert.ok(main.ctx.hasLocalServices(), "the POST counts as a service");

  // Before this change the session had no `done` yet, so cleanup counted a
  // service it could not wait for and quiesce gave up with an error.
  await main.ctx.quiesce();
  await settled;
  // A User's Stop is a cancellation: the page can retry instead of seeing a
  // failure report for a request it stopped itself.
  assert.equal(failure?.code, "PAIRING_ABORTED");
  assert.equal(main.ctx.pairingSessions.size, 0);
  assert.equal(main.ctx.cleanupDone, true);
});

test("a Local Computer spawn error clears its handle so quiesce converges", {
  timeout: 20_000,
}, () => {
  assertQuiesceProbe("spawn-error");
});

test("quiesce waits out an exit-before-close Local Computer without starving timers", {
  timeout: 20_000,
}, () => {
  assertQuiesceProbe("exit-before-close");
});

test("before-quit waits for a stopped Local Computer's pending close", { timeout: 20_000 }, () => {
  assertQuiesceProbe("before-quit");
});

test("a failed cleanup cancels the quit and allows a retry", { timeout: 10000 }, async (t) => {
  const main = createLifecycleShell(t);
  main.ctx.stopAllLocalComputers = async () => {
    throw new Error("the daemon did not stop");
  };

  let prevented = false;
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  for (let attempt = 0; attempt < 50; attempt += 1) await flush();

  assert.equal(main.quitCalls(), 0, "a failed cleanup does not quit");
  assert.equal(main.ctx.quitting, false);
  assert.equal(main.ctx.userQuitting, false);
  assert.equal(main.errors.length, 1, "the User sees why the quit was cancelled");
  assert.match(main.errors[0].title, /did not quit/i);

  main.ctx.stopAllLocalComputers = async () => {};
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  for (let attempt = 0; attempt < 50 && main.quitCalls() === 0; attempt += 1) await flush();
  assert.equal(main.quitCalls(), 1, "a retry after cleanup succeeds");
});

test("the native menu explicitly reports an up-to-date manual check", async (t) => {
  const main = createLifecycleShell(t);
  main.ctx.desktopUpdater = {
    check: async () => ({ ok: true, status: "upToDate" }),
  };
  await main.ctx.checkForUpdateFromMenu();
  assert.equal(main.dialogs.length, 1);
  assert.equal(main.dialogs[0].message, "Neha is up to date.");
});

test("a Beta offered by the shell has a menu download and a manual prompt", async (t) => {
  const main = createLifecycleShell(t);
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
  main.ctx.desktopUpdater = {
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
  main.ctx.installMenu();

  const available = main.menu().find((item) => item.label === "Update Available");
  assert.ok(available, "an available Beta gets a top-level menu");
  assert.equal(available.submenu[0].label, "Download Update to v2026.12.0-beta.1");
  available.submenu[0].click();
  await flush();
  assert.equal(downloads, 1);

  // A manual check must offer the download instead of saying nothing.
  main.setDialogResponse(0);
  await main.ctx.checkForUpdateFromMenu();
  const dialog = main.dialogs.at(-1);
  assert.equal(dialog.buttons[0], "Not now");
  assert.equal(dialog.buttons[1], "Download Update");
  assert.equal(dialog.cancelId, 0);
  assert.equal(dialog.defaultId, 1);
  assert.equal(dialog.noLink, true);
  assert.match(dialog.message, /Beta/);
  assert.match(dialog.detail, /Back up your local Space data before updating\./);
  assert.equal(dismissed, 1);
});

test("native update failures log the cause and show calm copy", async (t) => {
  const main = createLifecycleShell(t);
  const secret = "EACCES: permission denied, open '/home/ada/.config/neha/update.yml'";
  main.ctx.desktopUpdater = {
    check: async () => ({ ok: false, error: secret }),
    openReleaseNotes: async () => {
      throw new Error(secret);
    },
    install: async () => ({ ok: false, error: secret }),
    download: async () => ({ ok: false, error: secret }),
  };

  await main.ctx.checkForUpdateFromMenu();
  assert.equal(main.errors.at(-1).title, "Neha update failed");
  assert.equal(main.errors.at(-1).message, "The update could not be completed. Try again.");

  await main.ctx.openReleaseNotesFromMenu();
  assert.equal(main.errors.at(-1).title, "Release notes could not be opened");
  assert.equal(main.errors.at(-1).message, "Release notes could not be opened. Try again.");

  await main.ctx.installUpdateFromMenu();
  assert.equal(main.errors.at(-1).title, "Neha update failed");

  await main.ctx.downloadUpdateFromMenu();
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
      const main = createLifecycleShell(t, { platform });
      main.ctx.model = selection.setQuitOnClose(main.ctx.model, quitOnClose === true);
      main.handlers.get("window-all-closed")();
      await flush();
      assert.equal(main.quitCalls(), 0, `${platform} keeps running after its last window closes`);
      assert.equal(main.ctx.quitting, false);
    }
  }
  for (const platform of ["darwin", "win32"]) {
    const main = createLifecycleShell(t, { platform });
    main.ctx.model = selection.setQuitOnClose(main.ctx.model, true);
    main.handlers.get("window-all-closed")();
    for (let attempt = 0; attempt < 50 && main.quitCalls() === 0; attempt += 1) await flush();
    assert.equal(
      main.quitCalls(),
      1,
      `${platform} quits with its last window when Quit on close is on`,
    );
  }
  const linux = createLifecycleShell(t, { platform: "linux" });
  linux.handlers.get("window-all-closed")();
  for (let attempt = 0; attempt < 50 && linux.quitCalls() === 0; attempt += 1) await flush();
  assert.equal(linux.quitCalls(), 1, "Linux quits with its last window");
});

test("the keep-running notice marker is saved once in the desktop model", (t) => {
  const main = createLifecycleShell(t);
  assert.equal(main.ctx.markKeepRunningNoticeSeen(), true);
  assert.equal(main.ctx.model.keepRunningNoticeSeen, true);
  assert.equal(
    main.ctx.markKeepRunningNoticeSeen(),
    false,
    "a second close never spends the marker again",
  );
  const saved = JSON.parse(fs.readFileSync(path.join(main.home, "desktop-space.json"), "utf8"));
  assert.equal(saved.keepRunningNoticeSeen, true);
  assert.equal(main.ctx.model.keepRunningNoticeSeen, true);
});

test("startup resumes saved paired remote Spaces after the saved Space opens", async (t) => {
  let ready;
  const main = createLifecycleShell(t, {
    onReady: (callback) => {
      ready = callback;
    },
    lib: {
      updater: {
        createDesktopUpdater: () => ({ subscribe() {}, start() {}, stop() {} }),
      },
    },
  });
  let opened = false;
  let startedAfterOpen = false;
  main.ctx.installUiProtocol = () => {};
  main.ctx.installTray = () => {};
  main.ctx.createWindow = () => {};
  main.ctx.registerIpc = () => {};
  main.ctx.installMenu = () => {};
  main.ctx.openSavedSpace = async () => {
    opened = true;
  };
  main.ctx.startSavedComputerControllers = () => {
    startedAfterOpen = opened === true;
  };
  await ready();
  assert.equal(
    startedAfterOpen,
    true,
    "every saved paired remote Space starts after the saved Space is resolved",
  );
});

test("the desktop updater skips its backup while the Local Space awaits recovery", async (t) => {
  let ready;
  let updaterOptions;
  const main = createLifecycleShell(t, {
    onReady: (callback) => {
      ready = callback;
    },
    lib: {
      updater: {
        createDesktopUpdater: (options) => {
          updaterOptions = options;
          return { subscribe() {}, start() {}, stop() {} };
        },
      },
    },
  });
  main.ctx.installUiProtocol = () => {};
  main.ctx.installTray = () => {};
  main.ctx.createWindow = () => {};
  main.ctx.registerIpc = () => {};
  main.ctx.installMenu = () => {};
  main.ctx.openSavedSpace = async () => {};
  await ready();
  assert.equal(typeof updaterOptions.shouldBackupDatabase, "function");
  main.ctx.localSpaceRecovery = {
    spaceRefused: true,
    spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
    reason: "previous projection rebuild did not finish",
  };
  assert.equal(updaterOptions.shouldBackupDatabase(), false);
  main.ctx.localSpaceRecovery = null;
  assert.equal(updaterOptions.shouldBackupDatabase(), true);
  assert.equal(typeof updaterOptions.isMainWindowVisible, "function");
  main.ctx.mainWindow = { isDestroyed: () => false, isVisible: () => false };
  assert.equal(
    updaterOptions.isMainWindowVisible(),
    false,
    "a hidden window restores hidden after a remote restart",
  );
  main.ctx.mainWindow = { isDestroyed: () => false, isVisible: () => true };
  assert.equal(updaterOptions.isMainWindowVisible(), true);
});

function startupShell(t, options = {}) {
  let ready;
  const windows = [];
  class StartupWindow extends EventEmitter {
    constructor(windowOptions) {
      super();
      this.options = windowOptions;
      this.hidden = windowOptions.show === false;
      this.showCalls = 0;
      this.focusCalls = 0;
      this.destroyed = false;
      this.children = [];
      this.contentView = {
        addChildView: () => {},
        removeChildView: () => {},
      };
      windows.push(this);
    }
    isDestroyed() {
      return this.destroyed;
    }
    isMinimized() {
      return false;
    }
    restore() {}
    show() {
      this.showCalls += 1;
      this.hidden = false;
    }
    focus() {
      this.focusCalls += 1;
    }
    hide() {
      this.hidden = true;
    }
    setTitle() {}
    getContentSize() {
      return [1200, 800];
    }
    setBackgroundColor() {}
  }
  const main = createLifecycleShell(t, {
    platform: options.platform ?? "darwin",
    BrowserWindow: StartupWindow,
    Tray: options.Tray,
    env: options.env,
    onReady: (callback) => {
      ready = callback;
    },
    lib: {
      updater: {
        PENDING_UPDATE_FILE: "desktop-update-pending.json",
        PENDING_UPDATE_TTL_MS: 5 * 60 * 1000,
        createDesktopUpdater: () => ({ subscribe() {}, start() {}, stop() {} }),
      },
    },
  });
  main.ctx.installUiProtocol = () => {};
  if (!options.realTray) main.ctx.installTray = () => {};
  main.ctx.installMenu = () => {};
  main.ctx.registerIpc = () => {};
  main.ctx.openSavedSpace = async () => {};
  main.ctx.startSavedComputerControllers = () => {};
  main.ctx.markDesktopLinkReady = () => {};
  main.ctx.handleDeepLinkArgv = () => {};
  main.ctx.syncCompanion = () => {};
  main.ctx.spaceMonitor = null;
  return { main, windows, ready: () => ready() };
}

function writePendingUpdate(main, pending) {
  const file = path.join(main.home, "desktop-update-pending.json");
  fs.writeFileSync(file, typeof pending === "string" ? pending : JSON.stringify(pending));
  return file;
}

function pendingUpdate(overrides = {}) {
  return {
    fromVersion: "0.2.0",
    toVersion: "0.2.1",
    restoreHidden: true,
    source: "remote",
    ts: Date.now(),
    ...overrides,
  };
}

test("a fresh pending update marker starts hidden in the tray on macOS and Windows", async (t) => {
  for (const platform of ["darwin", "win32"]) {
    const { main, windows, ready } = startupShell(t, { platform });
    const pendingFile = writePendingUpdate(main, pendingUpdate());
    await ready();
    assert.equal(windows.length, 1, platform);
    assert.equal(windows[0].options.show, false, platform);
    assert.equal(windows[0].showCalls, 0, platform);
    assert.equal(windows[0].focusCalls, 0, platform);
    assert.equal(fs.existsSync(pendingFile), false, `${platform} consumes the marker`);
  }
});

test("an expired, future, or malformed pending marker starts visible and is consumed", async (t) => {
  const cases = [
    ["expired", pendingUpdate({ ts: Date.now() - 5 * 60 * 1000 - 1_000 })],
    ["future", pendingUpdate({ ts: Date.now() + 60_000 })],
    ["restoreHidden false", pendingUpdate({ restoreHidden: false })],
    ["restoreHidden string", pendingUpdate({ restoreHidden: "true" })],
    ["missing ts", { ...pendingUpdate(), ts: undefined }],
    ["malformed", "{"],
    ["array", "[]"],
  ];
  for (const [name, pending] of cases) {
    const { main, windows, ready } = startupShell(t, { platform: "darwin" });
    const pendingFile = writePendingUpdate(main, pending);
    await ready();
    assert.equal(windows.length, 1, name);
    assert.equal(windows[0].options.show, true, name);
    assert.equal(windows[0].showCalls, 0, name);
    assert.equal(windows[0].focusCalls, 0, name);
    assert.equal(fs.existsSync(pendingFile), false, `${name} consumes the marker`);
  }
});

test("screenshot capture and Linux never start hidden after a pending update marker", async (t) => {
  for (const scenario of [
    { platform: "darwin", env: { NEHA_DESKTOP_CAPTURE: "/tmp/neha-capture.png" } },
    { platform: "linux" },
  ]) {
    const { main, windows, ready } = startupShell(t, scenario);
    const pendingFile = writePendingUpdate(main, pendingUpdate());
    await ready();
    assert.equal(windows.length, 1);
    assert.equal(windows[0].options.show, true);
    assert.equal(windows[0].showCalls, 0);
    assert.equal(windows[0].focusCalls, 0);
    assert.equal(fs.existsSync(pendingFile), false);
  }
});

test("second-instance and a tray click reveal a window started hidden after a remote update", async (t) => {
  const recording = createRecordingTray();
  const { main, windows, ready } = startupShell(t, {
    platform: "win32",
    Tray: recording.Tray,
    realTray: true,
  });
  writePendingUpdate(main, pendingUpdate());
  await ready();
  assert.equal(windows[0].options.show, false);
  assert.equal(windows[0].showCalls, 0);
  assert.equal(recording.trays.length, 1);
  assert.equal(typeof recording.trays[0].handlers.click, "function");
  recording.trays[0].handlers.click();
  assert.equal(windows[0].showCalls, 1);
  assert.equal(windows[0].focusCalls, 1);
  assert.equal(typeof main.handlers.get("second-instance"), "function");
  main.handlers.get("second-instance")({}, []);
  assert.equal(windows[0].showCalls, 2);
  assert.equal(windows[0].focusCalls, 2);
});

test("startup consumes one pending marker and shares it with the hidden-restore check and updater", async (t) => {
  let ready;
  let updaterOptions;
  const main = createLifecycleShell(t, {
    platform: "darwin",
    onReady: (callback) => {
      ready = callback;
    },
    lib: {
      updater: {
        PENDING_UPDATE_FILE: "desktop-update-pending.json",
        PENDING_UPDATE_TTL_MS: 5 * 60 * 1000,
        createDesktopUpdater: (options) => {
          updaterOptions = options;
          return {
            consumeLibraryQuit: () => null,
            getState: () => ({ autoInstall: false }),
            subscribe() {},
            start() {},
            stop() {},
          };
        },
      },
    },
  });
  const pending = pendingUpdate({ source: "auto" });
  const pendingFile = writePendingUpdate(main, pending);
  main.ctx.installUiProtocol = () => {};
  main.ctx.installTray = () => {};
  let createdOptions = null;
  main.ctx.createWindow = (options = {}) => {
    createdOptions = options;
  };
  main.ctx.registerIpc = () => {};
  main.ctx.installMenu = () => {};
  main.ctx.openSavedSpace = async () => {};
  main.ctx.startSavedComputerControllers = () => {};
  main.ctx.markDesktopLinkReady = () => {};
  main.ctx.handleDeepLinkArgv = () => {};
  main.ctx.syncCompanion = () => {};
  main.ctx.spaceMonitor = null;

  await ready();
  assert.equal(fs.existsSync(pendingFile), false, "the marker is consumed once");
  assert.equal(createdOptions.show, false, "a fresh marker still restores the hidden tray state");
  assert.deepEqual(
    updaterOptions.initialPending,
    pending,
    "the updater receives the same parsed marker the hidden-restore check used",
  );
});

test("the production updater quiesces with the update timeout while quit keeps five seconds", async (t) => {
  let ready;
  let updaterOptions;
  const main = createLifecycleShell(t, {
    onReady: (callback) => {
      ready = callback;
    },
    lib: {
      updater: {
        createDesktopUpdater: (options) => {
          updaterOptions = options;
          return {
            consumeLibraryQuit: () => null,
            getState: () => ({ autoInstall: false }),
            subscribe() {},
            start() {},
            stop() {},
          };
        },
      },
    },
  });
  main.ctx.installUiProtocol = () => {};
  main.ctx.installTray = () => {};
  main.ctx.createWindow = () => {};
  main.ctx.registerIpc = () => {};
  main.ctx.installMenu = () => {};
  main.ctx.openSavedSpace = async () => {};
  main.ctx.startSavedComputerControllers = () => {};
  main.ctx.markDesktopLinkReady = () => {};
  main.ctx.handleDeepLinkArgv = () => {};
  main.ctx.syncCompanion = () => {};
  main.ctx.spaceMonitor = null;
  await ready();

  const cleanupTimeouts = [];
  main.ctx.cleanup = async (timeoutMs) => {
    cleanupTimeouts.push(timeoutMs);
    main.ctx.cleanupDone = true;
  };
  await updaterOptions.quiesce();
  assert.deepEqual(cleanupTimeouts, [30_000]);

  cleanupTimeouts.length = 0;
  main.ctx.cleanupDone = false;
  let prevented = false;
  main.handlers.get("before-quit")({
    preventDefault: () => {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  await flush();
  await flush();
  assert.deepEqual(cleanupTimeouts, [5_000]);
});

test("toggling automatic updates restarts live computer daemons to refresh their greeting", async (t) => {
  let ready;
  let subscriber;
  const state = { autoInstall: false };
  const main = createLifecycleShell(t, {
    onReady: (callback) => {
      ready = callback;
    },
    lib: {
      updater: {
        createDesktopUpdater: () => ({
          getState: () => ({ ...state }),
          subscribe: (callback) => {
            subscriber = callback;
            return () => {};
          },
          start() {},
          stop() {},
        }),
      },
    },
  });
  main.ctx.installUiProtocol = () => {};
  main.ctx.installTray = () => {};
  main.ctx.createWindow = () => {};
  main.ctx.registerIpc = () => {};
  main.ctx.installMenu = () => {};
  main.ctx.openSavedSpace = async () => {};
  main.ctx.startSavedComputerControllers = () => {};
  main.ctx.markDesktopLinkReady = () => {};
  main.ctx.handleDeepLinkArgv = () => {};
  main.ctx.syncCompanion = () => {};
  main.ctx.spaceMonitor = null;
  const restarted = [];
  const live = { key: "acme", daemon: {} };
  const offline = { key: "studio", daemon: undefined };
  main.ctx.computerControllers.set("acme", live);
  main.ctx.computerControllers.set("studio", offline);
  main.ctx.controllerDaemonLive = (controller) => Boolean(controller.daemon);
  main.ctx.restartControllerDaemon = (controller, options) => {
    restarted.push([controller.key, options]);
  };

  await ready();
  assert.equal(typeof subscriber, "function");
  subscriber();
  assert.deepEqual(restarted, [], "unrelated updater state changes leave daemons alone");

  state.autoInstall = true;
  subscriber();
  assert.deepEqual(restarted, [["acme", { deferIfBusy: true }]]);
  subscriber();
  assert.equal(restarted.length, 1, "the same switch value never restarts twice");

  state.autoInstall = false;
  subscriber();
  assert.deepEqual(restarted.at(-1), ["acme", { deferIfBusy: true }]);
  assert.equal(restarted.length, 2);
});
