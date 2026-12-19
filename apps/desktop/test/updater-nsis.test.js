const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const fs = require("node:fs");
const Module = require("node:module");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const { STATUS, createUpdater } = require("../src/updater");

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

test("real NsisUpdater late quit is blocked after EPERM and retry reaches launch", async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-real-nsis-"));
  const electronAutoUpdater = new EventEmitter();
  const electron = { autoUpdater: electronAutoUpdater, shell: { openExternal: async () => {} } };
  const originalLoad = Module._load;
  Module._load = function (request, parent, isMain) {
    if (request === "electron") return electron;
    return originalLoad.call(this, request, parent, isMain);
  };
  t.after(() => {
    Module._load = originalLoad;
    fs.rmSync(home, { recursive: true, force: true });
  });

  const { NsisUpdater } = require("electron-updater/out/NsisUpdater");
  let updater;
  let blockedQuits = 0;
  let allowedQuits = 0;
  const app = {
    version: "0.2.0",
    isPackaged: true,
    getVersion: () => "0.2.0",
    quit() {
      const marker = updater.consumeLibraryQuit();
      if (marker.failed) {
        blockedQuits += 1;
        return;
      }
      allowedQuits += 1;
    },
  };
  const nsis = new NsisUpdater(null, app);
  nsis.logger = null;
  let fails = true;
  let launches = 0;
  nsis.spawnLog = () => {
    launches += 1;
    return fails
      ? Promise.reject(Object.assign(new Error("spawn EPERM"), { code: "EPERM" }))
      : Promise.resolve();
  };
  nsis.downloadedUpdateHelper = {
    file: path.join(home, "Neha-Setup-0.2.1.exe"),
    downloadedFileInfo: { isAdminRightsRequired: false },
    packageFile: null,
  };
  fs.writeFileSync(path.join(home, "Neha-Setup-0.2.1.exe"), "installer");
  assert.equal(nsis.installerPath, path.join(home, "Neha-Setup-0.2.1.exe"));
  nsis.checkForUpdates = async () => {
    nsis.emit("checking-for-update");
    const info = { version: "0.2.1" };
    nsis.emit("update-available", info);
    return { updateInfo: info };
  };
  nsis.downloadUpdate = async () => {
    nsis.emit("update-downloaded", { version: "0.2.1" });
  };

  const flags = { quitting: false, cleanupDone: false };
  let resolveExit;
  const exited = new Promise((resolve) => {
    resolveExit = resolve;
  });
  updater = createUpdater({
    app,
    env: {},
    fs,
    path,
    autoUpdater: nsis,
    electronAutoUpdater,
    userDataDir: () => home,
    spaceHome: () => path.join(home, "space"),
    currentVersion: "0.2.0",
    quiesce: async () => {},
    getQuitState: () => ({ ...flags }),
    setQuitState: (next) => Object.assign(flags, next),
    onInstallAborted: () => {},
    localState: () => ({}),
    log: () => {},
    openExternal: async () => {},
    timers: { setTimeout, clearTimeout, setInterval, clearInterval },
    waitForInstallExit: () => exited,
  });
  t.after(() => updater.dispose());

  assert.notEqual(nsis, electronAutoUpdater);
  await updater.check({ manual: true });
  const failed = await updater.install({ confirmed: true });
  await flush();
  assert.equal(failed.ok, false);
  assert.equal(failed.error, "spawn EPERM");
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(nsis.quitAndInstallCalled, false);
  assert.equal(launches, 1);
  assert.equal(blockedQuits, 1, "the real BaseUpdater late quit is consumed and blocked");
  assert.equal(allowedQuits, 0);

  app.quit();
  assert.equal(allowedQuits, 1, "a real user quit still passes through");

  fails = false;
  const retry = updater.install({ confirmed: true });
  await flush();
  await flush();
  assert.equal(launches, 2, "the retry reaches the real NSIS launch path");
  assert.equal(nsis.quitAndInstallCalled, true);
  assert.equal(allowedQuits, 2, "the successful library quit is allowed");
  resolveExit();
  assert.equal((await retry).ok, true);
});
