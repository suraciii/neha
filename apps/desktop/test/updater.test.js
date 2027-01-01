const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const {
  AUTO_INSTALL_POLL_MS,
  AUTO_INSTALL_STARTUP_GRACE_MS,
  CHECK_INTERVAL_MS,
  CLEANUP_TIMEOUT_MS,
  FIRST_CHECK_MS,
  IDLE_POLL_LIMIT,
  IDLE_POLL_MS,
  IDLE_TIMEOUT_MESSAGE,
  INSTALL_WATCHDOG_MS,
  NIGHTLY_CHECK_INTERVAL_MS,
  NIGHTLY_CHANNEL_URL,
  NIGHTLY_COMMITS_URL,
  PENDING_UPDATE_FILE,
  PERMISSION_REQUIRED_MESSAGE,
  RESUME_CHECK_DELAY_MS,
  STATUS,
  buildSupport,
  compareVersions,
  createDesktopUpdater,
  createUpdater,
  isNewerVersion,
  parseNightlyVersion,
} = require("../src/updater");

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
    pending() {
      return [...tasks.values()].map((task) => task.at - now);
    },
  };
}

function fakeUpdater(remoteVersion, options = {}) {
  const emitter = new EventEmitter();
  const calls = [];
  const api = Object.assign(emitter, {
    autoDownload: false,
    autoInstallOnAppQuit: true,
    allowPrerelease: true,
    allowDowngrade: true,
    async checkForUpdates() {
      calls.push("check");
      emitter.emit("checking-for-update");
      if (options.checkError) {
        emitter.emit("error", options.checkError);
        throw options.checkError;
      }
      const info = {
        version: remoteVersion,
        ...(options.downloadedFile ? { downloadedFile: options.downloadedFile } : {}),
      };
      emitter.emit("update-available", info);
      return { updateInfo: info };
    },
    async downloadUpdate() {
      calls.push("download");
      emitter.emit("download-progress", { percent: 42 });
      if (options.downloadError) {
        emitter.emit("error", options.downloadError);
        throw options.downloadError;
      }
      if (options.emitDownloaded !== false) {
        emitter.emit("update-downloaded", {
          version: remoteVersion,
          ...(options.downloadedFile ? { downloadedFile: options.downloadedFile } : {}),
        });
      }
      return options.downloadedFile ? [options.downloadedFile] : null;
    },
    quitAndInstall(...args) {
      calls.push(["quitAndInstall", ...args]);
      if (options.installError) throw options.installError;
    },
  });
  return { api, calls };
}

function flush() {
  return new Promise((resolve) => setImmediate(resolve));
}

function harness(t, options = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-updater-"));
  const userData = path.join(root, "user-data");
  const spaceHome = path.join(root, "space");
  fs.mkdirSync(userData, { recursive: true });
  fs.mkdirSync(spaceHome, { recursive: true });
  const clock = fakeClock();
  const flags = { quitting: false, cleanupDone: false };
  let userQuitting = false;
  const events = [];
  const logs = [];
  const updaters = [];
  const currentVersion = options.currentVersion ?? "0.2.0";
  const base = {
    app: {
      isPackaged: options.packaged ?? true,
      getVersion: () => options.appVersion ?? currentVersion,
    },
    env: options.env ?? {},
    fs,
    path,
    userDataDir: () => userData,
    spaceHome: () => spaceHome,
    currentVersion,
    cleanup:
      options.cleanup ??
      (async () => {
        events.push("cleanup");
        flags.cleanupDone = true;
      }),
    getQuitState: () => ({ ...flags, userQuitting }),
    setQuitState: (next) => {
      flags.quitting = next.quitting;
      flags.cleanupDone = next.cleanupDone;
    },
    onInstallAborted: options.onInstallAborted ?? (() => {}),
    waitForInstallExit: options.waitForInstallExit ?? (async () => {}),
    localState: options.localState ?? (() => ({})),
    log: (...args) => logs.push(args.map(String).join(" ")),
    openExternal: async (url) => events.push(["openExternal", url]),
    timers: clock,
  };
  function make(remoteVersion = "0.2.1", overrides = {}) {
    const fake = overrides.fake ?? fakeUpdater(remoteVersion, overrides.updaterOptions);
    const updater = createUpdater({
      ...base,
      ...overrides.deps,
      autoUpdater: overrides.autoUpdater ?? fake.api,
    });
    updaters.push(updater);
    return { updater, fake };
  }
  t.after(() => {
    for (const updater of updaters) updater.dispose();
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  });
  return {
    root,
    userData,
    spaceHome,
    clock,
    flags,
    events,
    logs,
    make,
    startUserQuit() {
      userQuitting = true;
      flags.quitting = true;
    },
  };
}

test("strict SemVer comparison orders Betas below their Stable release", () => {
  assert.equal(compareVersions("0.2.1", "0.2.0"), 1);
  assert.equal(compareVersions("0.10.0", "0.9.9"), 1);
  assert.equal(compareVersions("1.0.0", "0.99.99"), 1);
  assert.equal(compareVersions("0.2.10", "0.2.9"), 1);
  assert.equal(compareVersions("v0.2.1", "0.2.1"), 0);
  assert.equal(compareVersions("0.2.1-beta.1", "0.2.1-beta.2"), -1);
  assert.equal(compareVersions("0.2.1-beta.2", "0.2.1-beta.1"), 1);
  assert.equal(compareVersions("0.2.1-beta.98", "0.2.1"), -1);
  assert.equal(compareVersions("0.2.1", "0.2.1-beta.1"), 1);
  assert.equal(compareVersions("2027.1.0-beta.1", "2026.12.0"), 1);
  assert.equal(isNewerVersion("0.2.0", "0.2.0"), false);
  assert.equal(isNewerVersion("0.1.9", "0.2.0"), false);
  assert.equal(isNewerVersion("0.2.1-beta.1", "0.2.0"), true);
  assert.equal(isNewerVersion("0.2.0", "0.2.0-beta.1"), true);
  for (const invalid of ["0.2", "0.2.1-nightly.1", "0.2.1+build", "00.2.1", "latest"]) {
    assert.equal(compareVersions(invalid, "0.2.0"), null, invalid);
  }
});

test("only packaged stable builds schedule the 20 second and 12 hour checks", async (t) => {
  const development = harness(t, { packaged: false });
  const dev = development.make();
  dev.updater.start();
  assert.deepEqual(development.clock.pending(), []);
  const devAnswer = await dev.updater.check({ manual: true });
  assert.equal(devAnswer.reason, "development");
  assert.match(devAnswer.message, /development build/i);
  assert.deepEqual(dev.fake.calls, []);

  const nightly = harness(t, { appVersion: "0.2.0-nightly.4" });
  const testBuild = nightly.make();
  testBuild.updater.start();
  assert.deepEqual(nightly.clock.pending(), []);
  assert.equal((await testBuild.updater.check({ manual: true })).reason, "nightly");
  assert.deepEqual(testBuild.fake.calls, []);

  const channel = harness(t, { env: { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" } });
  const channelBuild = channel.make();
  channelBuild.updater.start();
  assert.deepEqual(channel.clock.pending(), []);
  assert.equal((await channelBuild.updater.check({ manual: true })).reason, "nightly");
  assert.deepEqual(channelBuild.fake.calls, []);

  const stable = harness(t);
  const release = stable.make();
  release.updater.start();
  assert.deepEqual(stable.clock.pending(), [FIRST_CHECK_MS]);
  assert.equal(release.fake.api.autoDownload, true);
  assert.equal(release.fake.api.autoInstallOnAppQuit, false);
  stable.clock.advance(FIRST_CHECK_MS);
  await flush();
  assert.deepEqual(release.fake.calls, ["check", "download"]);
  assert.equal(release.updater.getState().status, STATUS.READY);
  assert.deepEqual(stable.clock.pending(), [CHECK_INTERVAL_MS]);
  stable.clock.advance(CHECK_INTERVAL_MS);
  await flush();
  assert.equal(release.fake.calls.filter((call) => call === "check").length, 2);
});

test("a remote version that is equal, older, or prerelease never downloads", async (t) => {
  for (const version of ["0.2.0", "0.1.9", "0.3.0-nightly.1", "not-a-version"]) {
    const h = harness(t);
    const { updater, fake } = h.make(version);
    const answer = await updater.check({ manual: true });
    assert.equal(answer.ok, true, version);
    assert.equal(updater.getState().status, STATUS.UP_TO_DATE, version);
    assert.equal(updater.getState().availableVersion, null, version);
    assert.deepEqual(fake.calls, ["check"], version);
  }
});

test("concurrent checks reuse one task and a manual press makes its result visible", async (t) => {
  const h = harness(t);
  let releaseCheck;
  const gate = new Promise((resolve) => {
    releaseCheck = resolve;
  });
  const fake = fakeUpdater("0.2.1");
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    await gate;
    const info = { version: "0.2.1" };
    fake.api.emit("update-available", info);
    return { updateInfo: info };
  };
  const { updater } = h.make("0.2.1", { fake });
  const silent = updater.check({ manual: false });
  const manual = updater.check({ manual: true });
  assert.equal(silent, manual);
  assert.equal(updater.getState().status, STATUS.CHECKING);
  releaseCheck();
  await manual;
  assert.equal(fake.calls.filter((call) => call === "check").length, 1);
  assert.equal(updater.getState().status, STATUS.READY);

  const again = updater.check({ manual: true });
  assert.notEqual(again, manual, "a completed task is not reused");
  await again;
  assert.equal(fake.calls.filter((call) => call === "check").length, 2);
});

test("a silent failure is logged without replacing the page with an error", async (t) => {
  const h = harness(t);
  const { updater } = h.make("0.2.1", {
    updaterOptions: { checkError: new Error("offline") },
  });
  const answer = await updater.check({ manual: false });
  assert.equal(answer.ok, false);
  assert.equal(updater.getState().status, STATUS.IDLE);
  assert.equal(updater.getState().error, null);
  assert.match(h.logs.join("\n"), /offline/);

  const manual = h.make("0.2.1", {
    updaterOptions: { checkError: new Error("offline") },
  });
  await manual.updater.check({ manual: true });
  assert.equal(manual.updater.getState().status, STATUS.ERROR);
  assert.equal(manual.updater.getState().error, "offline");

  const download = h.make("0.2.1", {
    updaterOptions: { downloadError: new Error("connection lost") },
  });
  await download.updater.check({ manual: false });
  assert.equal(download.updater.getState().status, STATUS.IDLE);
  assert.equal(download.updater.getState().error, null);
  assert.match(h.logs.join("\n"), /connection lost/);
  const manualDownload = h.make("0.2.1", {
    updaterOptions: { downloadError: new Error("connection lost") },
  });
  await manualDownload.updater.check({ manual: true });
  assert.equal(manualDownload.updater.getState().status, STATUS.ERROR);
  assert.equal(manualDownload.updater.getState().reason, "download-failed");
});

test("a missing latest feed is no update even for a manual check", async (t) => {
  for (const error of [
    Object.assign(new Error("latest.yml not found"), {
      code: "ERR_UPDATER_LATEST_VERSION_NOT_FOUND",
    }),
    Object.assign(new Error("HttpError: 404"), { statusCode: 404 }),
    Object.assign(new Error("No published versions on GitHub"), {
      code: "ERR_UPDATER_NO_PUBLISHED_VERSIONS",
    }),
  ]) {
    const h = harness(t);
    const { updater } = h.make("0.2.1", { updaterOptions: { checkError: error } });
    const answer = await updater.check({ manual: true });
    assert.equal(answer.ok, true, error.code ?? error.message);
    assert.equal(updater.getState().status, STATUS.UP_TO_DATE);
    assert.equal(updater.getState().error, null);

    const silent = h.make("0.2.1", { updaterOptions: { checkError: error } });
    const silentAnswer = await silent.updater.check({ manual: false });
    assert.equal(silentAnswer.ok, true);
    assert.equal(silent.updater.getState().status, STATUS.IDLE);
  }

  // A real failure still surfaces on a manual check.
  const h = harness(t);
  const { updater } = h.make("0.2.1", {
    updaterOptions: { checkError: new Error("offline") },
  });
  assert.equal((await updater.check({ manual: true })).ok, false);
  assert.equal(updater.getState().status, STATUS.ERROR);
});

test("dismissal survives restart and a newer ready version clears it", async (t) => {
  const h = harness(t);
  const first = h.make("0.2.1");
  await first.updater.check({ manual: true });
  assert.equal(first.updater.dismiss().ok, true);
  assert.equal(first.updater.getState().dismissedVersion, "0.2.1");
  const file = path.join(h.userData, "desktop-update.json");
  assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).dismissedVersion, "0.2.1");

  const restarted = h.make("0.2.1");
  assert.equal(restarted.updater.getState().dismissedVersion, "0.2.1");
  await restarted.updater.check({ manual: true });
  assert.equal(restarted.updater.getState().dismissedVersion, "0.2.1");

  const newer = h.make("0.2.2");
  await newer.updater.check({ manual: true });
  assert.equal(newer.updater.getState().dismissedVersion, null);
  assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).dismissedVersion, null);
});

test("the Beta preference persists and a Beta waits for the User to download it", async (t) => {
  const h = harness(t, { currentVersion: "2026.11.0" });
  const { updater, fake } = h.make("2026.12.0-beta.1");
  assert.equal(updater.getState().receiveBeta, false);

  assert.deepEqual(updater.setReceiveBeta(true), { ok: true, receiveBeta: true });
  assert.equal(fake.api.allowPrerelease, true);
  assert.equal(fake.api.allowDowngrade, false);
  assert.equal(fake.api.autoDownload, false);
  const file = path.join(h.userData, "desktop-update.json");
  assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).receiveBeta, true);

  const answer = await updater.check({ manual: true });
  assert.equal(answer.ok, true);
  assert.equal(updater.getState().status, STATUS.AVAILABLE);
  assert.equal(updater.getState().availableVersion, "2026.12.0-beta.1");
  assert.deepEqual(fake.calls, ["check"]);

  // A dismissed Beta survives a restart, and the choice before it does too.
  assert.equal(updater.dismiss().ok, true);
  const restarted = h.make("2026.12.0-beta.1");
  assert.equal(restarted.updater.getState().dismissedVersion, "2026.12.0-beta.1");
  assert.equal(restarted.updater.getState().receiveBeta, true);

  // Turning Beta off withdraws only the Beta offer; nothing is downgraded.
  assert.deepEqual(updater.setReceiveBeta(false), { ok: true, receiveBeta: false });
  assert.equal(updater.getState().status, STATUS.IDLE);
  assert.equal(updater.getState().availableVersion, null);
  assert.equal(fake.api.allowPrerelease, false);
});

test("a Beta downloads only when the User accepts it", async (t) => {
  const h = harness(t, { currentVersion: "2026.11.0" });
  const { updater, fake } = h.make("2026.12.0-beta.1");
  updater.setReceiveBeta(true);
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.AVAILABLE);
  assert.deepEqual(fake.calls, ["check"]);

  const download = await updater.download();
  assert.equal(download.ok, true);
  assert.deepEqual(fake.calls, ["check", "download"]);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "2026.12.0-beta.1");

  // A Beta installer starts on the Beta track by default.
  const beta = harness(t, { currentVersion: "2026.12.0-beta.1", appVersion: "2026.12.0-beta.1" });
  const betaBuild = beta.make("2026.12.0-beta.2");
  assert.equal(betaBuild.updater.getState().receiveBeta, true);
  assert.equal(betaBuild.fake.api.allowPrerelease, true);
});

test("a Beta download owns the update slot against checks and the Beta switch", async (t) => {
  const h = harness(t, { currentVersion: "2026.11.0" });
  const { updater, fake } = h.make("2026.12.0-beta.1");
  updater.setReceiveBeta(true);
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.AVAILABLE);

  let finishDownload;
  const gate = new Promise((resolve) => {
    finishDownload = resolve;
  });
  fake.api.downloadUpdate = async () => {
    fake.calls.push("download");
    await gate;
    fake.api.emit("update-downloaded", { version: "2026.12.0-beta.1" });
  };
  const pending = updater.download();
  await flush();
  assert.equal(updater.getState().status, STATUS.DOWNLOADING);

  // A concurrent check joins the download task instead of starting a second
  // metadata read that would replace the downloading state.
  const concurrentCheck = updater.check({ manual: true });
  assert.equal(concurrentCheck, pending);
  assert.equal(fake.calls.filter((call) => call === "check").length, 1);

  // A second download and the Beta switch are refused while the download runs.
  const secondDownload = await updater.download();
  assert.equal(secondDownload.ok, false);
  assert.match(secondDownload.message, /in progress/i);
  const toggle = updater.setReceiveBeta(false);
  assert.equal(toggle.ok, false);
  assert.equal(toggle.receiveBeta, true);
  assert.equal(updater.getState().receiveBeta, true);
  assert.match(toggle.message, /downloading or installing/i);

  finishDownload();
  const answer = await pending;
  assert.equal(answer.ok, true);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(fake.calls.filter((call) => call === "download").length, 1);
});

test("the Beta switch stays locked while an update installs", async (t) => {
  const h = harness(t, { waitForInstallExit: () => new Promise(() => {}) });
  const { updater } = h.make();
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  const installing = updater.install({ confirmed: true });
  await flush();
  assert.equal(updater.getState().status, STATUS.INSTALLING);

  const toggle = updater.setReceiveBeta(true);
  assert.equal(toggle.ok, false);
  assert.equal(toggle.receiveBeta, false);
  assert.equal(updater.getState().receiveBeta, false);
  // A check during the install still joins the install instead of reading a
  // feed while the process is quitting.
  assert.equal(updater.check({ manual: true }), installing);

  h.clock.advance(INSTALL_WATCHDOG_MS);
  assert.equal((await installing).reason, "install-timeout");
});

test("install waits for cleanup, backs up only the three database files, then quits", async (t) => {
  const copies = [];
  const h = harness(t, {
    cleanup: async () => {
      h.events.push("cleanup");
      h.flags.cleanupDone = true;
    },
  });
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  for (const suffix of ["", "-wal", "-shm"]) {
    fs.writeFileSync(path.join(db, `neha.sqlite3${suffix}`), `database${suffix}`);
  }
  fs.mkdirSync(path.join(h.spaceHome, "blobs"), { recursive: true });
  fs.writeFileSync(path.join(h.spaceHome, "blobs", "large.bin"), "never copy this");
  const trackedFs = {
    ...fs,
    copyFileSync(from, to) {
      copies.push(path.basename(from));
      h.events.push(`copy:${path.basename(from)}`);
      return fs.copyFileSync(from, to);
    },
  };
  const { updater, fake } = h.make("0.2.1", { deps: { fs: trackedFs } });
  const quitAndInstall = fake.api.quitAndInstall;
  fake.api.quitAndInstall = (...args) => {
    h.events.push(["quitAndInstall", ...args]);
    quitAndInstall(...args);
  };
  await updater.check({ manual: true });
  h.events.length = 0;
  const answer = await updater.install();
  assert.equal(answer.ok, true);
  assert.deepEqual(copies, ["neha.sqlite3", "neha.sqlite3-wal", "neha.sqlite3-shm"]);
  assert.deepEqual(h.events, [
    "cleanup",
    "copy:neha.sqlite3",
    "copy:neha.sqlite3-wal",
    "copy:neha.sqlite3-shm",
    ["quitAndInstall", true, true],
  ]);
  assert.deepEqual(
    fs.readdirSync(path.join(h.userData, "space-db-backup", "spaces", "space-1")).sort(),
    ["neha.sqlite3", "neha.sqlite3-shm", "neha.sqlite3-wal"],
  );
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
  assert.deepEqual(h.flags, { quitting: true, cleanupDone: true });
  assert.equal(fake.calls.at(-1)[0], "quitAndInstall");
});

test("update backup follows the unified host and Space database layout", async (t) => {
  const h = harness(t, { cleanup: async () => {} });
  const host = path.join(h.spaceHome, "host", "host.db");
  const space = path.join(h.spaceHome, "spaces", "space-1", "db", "neha.sqlite3");
  fs.mkdirSync(path.dirname(host), { recursive: true });
  fs.mkdirSync(path.dirname(space), { recursive: true });
  fs.writeFileSync(host, "host database");
  fs.writeFileSync(space, "space database");
  fs.writeFileSync(
    path.join(h.spaceHome, "spaces", "space-1", "db", "unrelated.bin"),
    "never copy",
  );
  const { updater, fake } = h.make("0.2.1");
  await updater.check({ manual: true });
  const answer = await updater.install();
  assert.equal(answer.ok, true);
  const backup = path.join(h.userData, "space-db-backup");
  assert.equal(fs.readFileSync(path.join(backup, "host", "host.db"), "utf8"), "host database");
  assert.equal(
    fs.readFileSync(path.join(backup, "spaces", "space-1", "neha.sqlite3"), "utf8"),
    "space database",
  );
  assert.equal(fs.existsSync(path.join(backup, "spaces", "space-1", "unrelated.bin")), false);
  assert.equal(fake.calls.at(-1)[0], "quitAndInstall");
});

test("update backup writes a manifest naming its files, data root, and versions", async (t) => {
  const h = harness(t);
  const host = path.join(h.spaceHome, "host", "host.db");
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(path.dirname(host), { recursive: true });
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(host, "host database");
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "space database");
  fs.writeFileSync(path.join(db, "neha.sqlite3-wal"), "write-ahead log");

  const { updater } = h.make("0.2.1");
  await updater.check({ manual: true });
  const answer = await updater.install();
  assert.equal(answer.ok, true);
  const manifest = JSON.parse(
    fs.readFileSync(path.join(h.userData, "space-db-backup", "backup-meta.json"), "utf8"),
  );
  assert.equal(manifest.fromVersion, "0.2.0");
  assert.equal(manifest.toVersion, "0.2.1");
  assert.equal(manifest.spaceHome, h.spaceHome);
  assert.equal(Number.isNaN(Date.parse(manifest.createdAt)), false);
  assert.deepEqual(manifest.files, [
    "host/host.db",
    "spaces/space-1/neha.sqlite3",
    "spaces/space-1/neha.sqlite3-wal",
  ]);
});

test("update backup skips Space import staging directories", async (t) => {
  const h = harness(t, { cleanup: async () => {} });
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  const staging = path.join(h.spaceHome, "spaces", "space-1.import-abc123", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.mkdirSync(staging, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "space database");
  fs.writeFileSync(path.join(staging, "neha.sqlite3"), "half-imported database");

  const { updater } = h.make("0.2.1");
  await updater.check({ manual: true });
  const answer = await updater.install();
  assert.equal(answer.ok, true);
  const backup = path.join(h.userData, "space-db-backup");
  assert.deepEqual(fs.readdirSync(path.join(backup, "spaces")), ["space-1"]);
  const manifest = JSON.parse(fs.readFileSync(path.join(backup, "backup-meta.json"), "utf8"));
  assert.deepEqual(manifest.files, ["spaces/space-1/neha.sqlite3"]);
});

test("an update skips the backup while a Local Space awaits recovery and keeps the healthy backup", async (t) => {
  const h = harness(t, { cleanup: async () => {} });
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "refused live database");
  const backup = path.join(h.userData, "space-db-backup");
  const previous = path.join(h.userData, "space-db-backup.old");
  fs.mkdirSync(backup, { recursive: true });
  fs.mkdirSync(previous, { recursive: true });
  fs.writeFileSync(path.join(backup, "healthy.sqlite3"), "healthy backup");
  fs.writeFileSync(path.join(previous, "older.sqlite3"), "older backup");
  const copies = [];
  const trackedFs = {
    ...fs,
    copyFileSync(from, to) {
      copies.push([String(from), String(to)]);
      return fs.copyFileSync(from, to);
    },
  };
  const { updater, fake } = h.make("0.2.1", {
    deps: { fs: trackedFs, shouldBackupDatabase: () => false },
  });
  await updater.check({ manual: true });
  const answer = await updater.install();
  assert.equal(answer.ok, true);
  assert.deepEqual(copies, []);
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
  assert.deepEqual(fs.readdirSync(backup), ["healthy.sqlite3"]);
  assert.deepEqual(fs.readdirSync(previous), ["older.sqlite3"]);
  assert.equal(fs.readFileSync(path.join(backup, "healthy.sqlite3"), "utf8"), "healthy backup");
  assert.match(h.logs.join("\n"), /pre-update Space database backup was skipped/);
  assert.equal(fake.calls.at(-1)[0], "quitAndInstall");
});

test("running local services require confirmation and name a remote session", async (t) => {
  const h = harness(t, {
    localState: () => ({ spaceRunning: true, computerRunning: true, remoteSession: true }),
  });
  const { updater, fake } = h.make();
  await updater.check({ manual: true });
  h.events.length = 0;
  const answer = await updater.install();
  assert.equal(answer.confirmationRequired, true);
  assert.equal(answer.remoteSession, true);
  assert.deepEqual(h.events, []);
  assert.equal(fake.calls.includes("check"), true);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  assert.equal(updater.getState().status, STATUS.READY);

  assert.equal((await updater.install({ confirmed: true })).ok, true);
  assert.equal(h.events[0], "cleanup");
});

test("an asynchronous installer error aborts the transaction and allows a retry", async (t) => {
  let exited = false;
  const h = harness(t, {
    waitForInstallExit: () => (exited ? Promise.resolve() : new Promise(() => {})),
  });
  const { updater, fake } = h.make();
  await updater.check({ manual: true });
  fake.api.quitAndInstall = (...args) => {
    fake.calls.push(["quitAndInstall", ...args]);
    setImmediate(() => fake.api.emit("error", new Error("installer missing")));
  };

  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "install-failed");
  assert.match(answer.error, /installer missing/);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().error, "installer missing");
  assert.deepEqual(h.flags, { quitting: false, cleanupDone: false });

  exited = true;
  fake.api.quitAndInstall = (...args) => fake.calls.push(["quitAndInstall", ...args]);
  assert.equal((await updater.install({ confirmed: true })).ok, true);
  assert.deepEqual(h.flags, { quitting: true, cleanupDone: true });
});

test("a synchronous installer throw and a silent watchdog both restore Ready", async (t) => {
  const thrown = harness(t);
  const first = thrown.make("0.2.1", {
    updaterOptions: { installError: new Error("spawn failed") },
  });
  await first.updater.check({ manual: true });
  assert.equal((await first.updater.install({ confirmed: true })).reason, "install-failed");
  assert.deepEqual(thrown.flags, { quitting: false, cleanupDone: false });
  assert.equal(first.updater.getState().status, STATUS.READY);

  const h = harness(t, { waitForInstallExit: () => new Promise(() => {}) });
  const second = h.make();
  second.updater.start();
  await second.updater.check({ manual: true });
  const installing = second.updater.install({ confirmed: true });
  await flush();
  assert.equal(second.updater.getState().status, STATUS.INSTALLING);
  h.clock.advance(INSTALL_WATCHDOG_MS);
  const answer = await installing;
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "install-timeout");
  assert.equal(second.updater.getState().status, STATUS.READY);
  assert.deepEqual(h.flags, { quitting: false, cleanupDone: false });
  assert.deepEqual(h.clock.pending(), [FIRST_CHECK_MS]);
});

test("a user quit during cleanup wins over the update transaction", async (t) => {
  let finishCleanup;
  let recoveries = 0;
  const h = harness(t, {
    onInstallAborted: () => {
      recoveries += 1;
    },
    cleanup: () => {
      h.flags.cleanupDone = true;
      return new Promise((resolve) => {
        finishCleanup = resolve;
      });
    },
  });
  const { updater, fake } = h.make();
  await updater.check({ manual: true });
  const installing = updater.install({ confirmed: true });
  await flush();
  h.startUserQuit();
  finishCleanup();
  const answer = await installing;
  assert.equal(answer.ok, false);
  assert.match(answer.message, /quitting/i);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  assert.equal(recoveries, 0);
  assert.deepEqual(h.flags, { quitting: true, cleanupDone: true });
});

test("a failed newer download invalidates the old Ready installer", async (t) => {
  const h = harness(t);
  const { updater, fake } = h.make("0.2.1");
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "0.2.1");

  fake.api.checkForUpdates = async () => {
    throw new Error("metadata offline");
  };
  await updater.check({ manual: true });
  assert.equal(
    updater.getState().status,
    STATUS.READY,
    "a check failure keeps the downloaded update",
  );

  fake.api.checkForUpdates = async () => {
    fake.api.emit("checking-for-update");
    const info = { version: "0.2.2" };
    fake.api.emit("update-available", info);
    return { updateInfo: info };
  };
  fake.api.downloadUpdate = async () => {
    const error = new Error("new download failed");
    fake.api.emit("error", error);
    throw error;
  };
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.ERROR);
  assert.equal(updater.getState().availableVersion, null);
  assert.equal(updater.getState().reason, "download-failed");
  assert.match((await updater.install({ confirmed: true })).message, /No update is ready/);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  await updater.check({ manual: false });
  assert.equal(updater.getState().status, STATUS.IDLE);
  assert.equal(updater.getState().availableVersion, null);
});

test("a cleanup timeout aborts installation and restores the quit flags", async (t) => {
  let finishCleanup;
  const h = harness(t, {
    cleanup: () => {
      h.events.push("cleanup");
      h.flags.cleanupDone = true;
      return new Promise((resolve) => {
        finishCleanup = resolve;
      });
    },
  });
  const { updater, fake } = h.make();
  updater.start();
  await updater.check({ manual: true });
  const installing = updater.install({ confirmed: true });
  assert.equal(updater.check({ manual: true }), installing);
  await flush();
  assert.equal(updater.getState().status, STATUS.INSTALLING);
  h.clock.advance(CLEANUP_TIMEOUT_MS);
  const answer = await installing;
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "cleanup-timeout");
  assert.match(answer.error, /40 seconds/);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.deepEqual(h.flags, { quitting: false, cleanupDone: false });
  assert.deepEqual(h.clock.pending(), [FIRST_CHECK_MS]);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  finishCleanup();
});

test("a background check keeps a ready update and never reports checking", async (t) => {
  const h = harness(t, { currentVersion: "2026.12.1" });
  const { updater, fake } = h.make("2026.12.2");
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "2026.12.2");

  const statuses = [];
  const stop = updater.subscribe((state) => statuses.push(state.status));
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    fake.api.emit("checking-for-update");
    await gate;
    return { updateInfo: { version: "2026.12.1" } };
  };
  const background = updater.check({ manual: false });
  await flush();
  assert.equal(updater.getState().status, STATUS.READY, "the restart offer survives the check");
  assert.equal(updater.getState().availableVersion, "2026.12.2");
  assert.equal(statuses.includes(STATUS.CHECKING), false);
  release();
  await background;
  stop();
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "2026.12.2");
  assert.equal(statuses.includes(STATUS.CHECKING), false);
  assert.equal(fake.calls.filter((call) => call === "download").length, 1);

  // A newer version discovered by the background check may switch to download.
  const statusesAgain = [];
  const stopAgain = updater.subscribe((state) => statusesAgain.push(state.status));
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    fake.api.emit("checking-for-update");
    return { updateInfo: { version: "2026.12.3" } };
  };
  await updater.check({ manual: false });
  stopAgain();
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "2026.12.3");
  assert.equal(statusesAgain.includes(STATUS.CHECKING), false);
  assert.equal(statusesAgain.includes(STATUS.DOWNLOADING), true);
});

test("an explicit no-update result never downloads", async (t) => {
  const h = harness(t);
  const fake = fakeUpdater("2026.12.2");
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    return { isUpdateAvailable: false, updateInfo: { version: "2026.12.2" } };
  };
  const { updater } = h.make("2026.12.2", { fake });
  const answer = await updater.check({ manual: true });
  assert.equal(answer.ok, true);
  assert.deepEqual(fake.calls, ["check"]);
  assert.equal(updater.getState().status, STATUS.UP_TO_DATE);
  assert.equal(updater.getState().availableVersion, null);
});

test("reads one desktop channel variable and refuses unknown channels", async (t) => {
  for (const [env, reason] of [
    [{ NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" }, "nightly"],
    [{ NEHA_DESKTOP_UPDATE_CHANNEL: "canary" }, "unsupported"],
    [{ NEHA_DESKTOP_UPDATE_CHANNEL: "nightly", GITHUB_RUN_NUMBER: "4" }, "nightly"],
  ]) {
    const h = harness(t, { env });
    const { updater } = h.make();
    updater.start();
    assert.deepEqual(h.clock.pending(), [], JSON.stringify(env));
    assert.equal(updater.getState().supported, false, JSON.stringify(env));
    assert.equal(updater.getState().reason, reason, JSON.stringify(env));
    if (reason === "unsupported") {
      assert.match(h.logs.join("\n"), /canary/, "the refused channel is recorded");
    }
  }

  const betaChannel = harness(t, { env: { NEHA_DESKTOP_UPDATE_CHANNEL: "beta" } });
  const { updater: betaUpdater } = betaChannel.make();
  betaUpdater.start();
  assert.deepEqual(betaChannel.clock.pending(), [FIRST_CHECK_MS]);
  assert.equal(betaUpdater.getState().supported, true);

  // The old NEHA_ prefix is no longer a channel switch.
  const legacy = harness(t, { env: { NEHA_UPDATE_CHANNEL: "nightly" } });
  const { updater } = legacy.make();
  updater.start();
  assert.deepEqual(legacy.clock.pending(), [FIRST_CHECK_MS]);
  assert.equal(updater.getState().supported, true);

  const stable = harness(t, { env: { NEHA_DESKTOP_UPDATE_CHANNEL: "stable" } });
  const { updater: stableUpdater } = stable.make();
  stableUpdater.start();
  assert.deepEqual(stable.clock.pending(), [FIRST_CHECK_MS]);
  assert.equal(stableUpdater.getState().supported, true);
});

test("retries a Windows-locked backup rename before publishing", async (t) => {
  const h = harness(t);
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  let renames = 0;
  const lockedFs = {
    ...fs,
    renameSync(from, to) {
      renames += 1;
      if (renames <= 2) {
        const error = new Error("resource busy");
        error.code = "EPERM";
        throw error;
      }
      return fs.renameSync(from, to);
    },
  };
  const sleeps = [];
  const { updater } = h.make("2026.12.2", {
    deps: { fs: lockedFs, sleep: async (milliseconds) => sleeps.push(milliseconds) },
  });
  await updater.check({ manual: true });
  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, true);
  assert.deepEqual(sleeps, [40, 80]);
  assert.equal(renames, 3);
  assert.deepEqual(fs.readdirSync(path.join(h.userData, "space-db-backup", "spaces", "space-1")), [
    "neha.sqlite3",
  ]);
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
});

test("a backup rename that stays locked fails the install and leaves no temporary directory", async (t) => {
  const h = harness(t);
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  const lockedFs = {
    ...fs,
    renameSync() {
      const error = new Error("resource busy");
      error.code = "EBUSY";
      throw error;
    },
  };
  const sleeps = [];
  const { updater, fake } = h.make("2026.12.2", {
    deps: { fs: lockedFs, sleep: async (milliseconds) => sleeps.push(milliseconds) },
  });
  await updater.check({ manual: true });
  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "backup-failed");
  assert.deepEqual(sleeps, [40, 80, 160, 320]);
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup")), false);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("wires the injected logger into the production updater", () => {
  const fake = fakeUpdater("2026.12.2");
  const logger = { info() {}, warn() {}, error() {}, debug() {} };
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-updater-logger-"));
  try {
    const updater = createDesktopUpdater({
      app: { isPackaged: true, getVersion: () => "2026.12.1" },
      env: {},
      fs,
      path,
      autoUpdater: fake.api,
      electron: { shell: { openExternal: async () => {} } },
      logger,
      userDataDir: () => home,
      spaceHome: () => path.join(home, "space"),
      currentVersion: "2026.12.1",
      log: () => {},
    });
    assert.equal(fake.api.logger, logger);
    updater.dispose();
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("an unsupported build constructs the production updater without loading Electron", () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-updater-no-electron-"));
  try {
    const app = {
      isPackaged: true,
      getVersion: () => "2026.12.1",
      getPath: () => home,
    };
    const updater = createDesktopUpdater({
      app,
      loadElectron: () => {
        throw new Error("electron must not be loaded");
      },
      support: { supported: false, reason: "development" },
      fs,
      path,
      userDataDir: () => home,
      spaceHome: () => path.join(home, "space"),
      currentVersion: "2026.12.1",
      log: () => {},
      openExternal: async () => {},
    });
    assert.equal(updater.getState().status, STATUS.IDLE);
    updater.dispose();
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a background check never replaces a newer staged update", async (t) => {
  const h = harness(t, { currentVersion: "2026.12.1" });
  const { updater, fake } = h.make("2026.12.3");
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "2026.12.3");
  const downloads = () => fake.calls.filter((call) => call === "download").length;
  const stagedDownloads = downloads();
  const statuses = [];
  const stop = updater.subscribe((state) => statuses.push(state.status));

  for (const remote of ["2026.12.3", "2026.12.2"]) {
    fake.api.checkForUpdates = async () => {
      fake.calls.push("check");
      return { updateInfo: { version: remote } };
    };
    const answer = await updater.check({ manual: false });
    assert.equal(answer.ok, true);
    assert.equal(downloads(), stagedDownloads, `remote ${remote} must not download`);
    assert.equal(updater.getState().status, STATUS.READY, remote);
    assert.equal(updater.getState().availableVersion, "2026.12.3", remote);
  }

  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    return { updateInfo: { version: "2026.12.4" } };
  };
  fake.api.downloadUpdate = async () => {
    fake.calls.push("download");
    fake.api.emit("update-downloaded", { version: "2026.12.4" });
  };
  await updater.check({ manual: false });
  stop();
  assert.equal(downloads(), stagedDownloads + 1, "a newer staged version downloads");
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "2026.12.4");
  assert.equal(statuses.includes(STATUS.CHECKING), false);
});

test("an install that starts during a check owns the state", async (t) => {
  const h = harness(t);
  const { updater, fake } = h.make("2026.12.2");
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  const downloads = () => fake.calls.filter((call) => call === "download").length;
  const stagedDownloads = downloads();

  let releaseCheck;
  const gate = new Promise((resolve) => {
    releaseCheck = resolve;
  });
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    await gate;
    return { updateInfo: { version: "2026.12.3" } };
  };
  const background = updater.check({ manual: false });
  await flush();
  assert.equal(updater.getState().status, STATUS.READY);

  const installing = updater.install({ confirmed: true });
  await flush();
  assert.equal(updater.getState().status, STATUS.INSTALLING);
  releaseCheck();
  const answer = await background;
  assert.equal(answer.ok, false);
  assert.match(answer.message, /already being installed/i);
  assert.equal(
    updater.getState().status,
    STATUS.INSTALLING,
    "the check does not overwrite the install",
  );
  assert.equal(downloads(), stagedDownloads, "the abandoned check does not download");
  await installing;
  assert.equal(updater.getState().status, STATUS.INSTALLING);
});

test("restores the previous backup with the rename retry policy", async (t) => {
  const h = harness(t);
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  const backup = path.join(h.userData, "space-db-backup");
  fs.mkdirSync(backup, { recursive: true });
  fs.writeFileSync(path.join(backup, "old.sqlite3"), "old database");

  let renames = 0;
  const flakyFs = {
    ...fs,
    renameSync(from, to) {
      renames += 1;
      // The first publish moves the old backup aside; the next five publish
      // attempts stay locked; the rollback then succeeds on its third attempt.
      if (renames >= 2 && renames <= 8) {
        const error = new Error("resource busy");
        error.code = "EBUSY";
        throw error;
      }
      return fs.renameSync(from, to);
    },
  };
  const sleeps = [];
  const { updater, fake } = h.make("2026.12.2", {
    deps: { fs: flakyFs, sleep: async (milliseconds) => sleeps.push(milliseconds) },
  });
  await updater.check({ manual: true });
  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "backup-failed");
  assert.deepEqual(sleeps, [40, 80, 160, 320, 40, 80]);
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.old")), false);
  assert.deepEqual(fs.readdirSync(backup), ["old.sqlite3"]);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("keeps the last recoverable backup when the rollback also stays locked", async (t) => {
  const h = harness(t);
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  const backup = path.join(h.userData, "space-db-backup");
  fs.mkdirSync(backup, { recursive: true });
  fs.writeFileSync(path.join(backup, "old.sqlite3"), "old database");

  let renames = 0;
  const lockedFs = {
    ...fs,
    renameSync(from, to) {
      renames += 1;
      if (renames > 1) {
        const error = new Error("resource busy");
        error.code = "EPERM";
        throw error;
      }
      return fs.renameSync(from, to);
    },
  };
  const sleeps = [];
  const { updater } = h.make("2026.12.2", {
    deps: { fs: lockedFs, sleep: async (milliseconds) => sleeps.push(milliseconds) },
  });
  await updater.check({ manual: true });
  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "backup-failed");
  assert.equal(sleeps.length, 8);
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
  assert.equal(fs.existsSync(backup), false);
  assert.deepEqual(fs.readdirSync(path.join(h.userData, "space-db-backup.old")), ["old.sqlite3"]);
  assert.match(h.logs.join("\n"), /could not restore the previous Space database backup/);
});

test("a check error cannot abort an install that started after it", async (t) => {
  const h = harness(t);
  let releaseExit;
  const exited = new Promise((resolve) => {
    releaseExit = resolve;
  });
  const { updater, fake } = h.make("2026.12.3", {
    deps: { waitForInstallExit: () => exited },
  });
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);

  let releaseCheck;
  const gate = new Promise((resolve) => {
    releaseCheck = resolve;
  });
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    await gate;
    const error = new Error("metadata offline");
    fake.api.emit("error", error);
    throw error;
  };
  const background = updater.check({ manual: false });
  await flush();
  assert.equal(updater.getState().status, STATUS.READY);

  const installing = updater.install({ confirmed: true });
  await flush();
  assert.equal(updater.getState().status, STATUS.INSTALLING);
  releaseCheck();
  const answer = await background;
  assert.equal(answer.ok, false);
  assert.equal(
    updater.getState().status,
    STATUS.INSTALLING,
    "the check error does not abort the install",
  );
  assert.equal(updater.getState().error, null);

  releaseExit();
  assert.equal((await installing).ok, true, "the install transaction still completes");
  assert.equal(updater.getState().status, STATUS.INSTALLING);
});

test("a stale check cannot revive a missing installer as Ready", async (t) => {
  const h = harness(t);
  const { updater, fake } = h.make("2026.12.3");
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  fake.api.installerPath = path.join(h.root, "missing-installer.exe");

  let releaseCheck;
  const gate = new Promise((resolve) => {
    releaseCheck = resolve;
  });
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    await gate;
    return { updateInfo: { version: "2026.12.2" } };
  };
  const background = updater.check({ manual: false });
  await flush();

  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "installer-missing");
  assert.equal(updater.getState().status, STATUS.ERROR);
  assert.equal(updater.getState().availableVersion, null);

  releaseCheck();
  const stale = await background;
  assert.equal(stale.ok, false);
  assert.equal(
    updater.getState().status,
    STATUS.ERROR,
    "the stale check does not show a Ready update",
  );
  assert.equal(updater.getState().reason, "installer-missing");
  assert.equal(updater.getState().availableVersion, null);
});

test("two consecutive failed backups keep the last recoverable copy", async (t) => {
  const h = harness(t);
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  const backup = path.join(h.userData, "space-db-backup");
  fs.mkdirSync(backup, { recursive: true });
  fs.writeFileSync(path.join(backup, "old.sqlite3"), "old database");

  let renames = 0;
  const lockedFs = {
    ...fs,
    renameSync(from, to) {
      renames += 1;
      if (renames === 1) return fs.renameSync(from, to);
      const error = new Error("resource busy");
      error.code = "EPERM";
      throw error;
    },
  };
  const { updater } = h.make("2026.12.3", {
    deps: { fs: lockedFs, sleep: async () => {} },
  });
  await updater.check({ manual: true });

  const first = await updater.install({ confirmed: true });
  assert.equal(first.reason, "backup-failed");
  const recoverable = path.join(h.userData, "space-db-backup.old", "old.sqlite3");
  assert.equal(fs.existsSync(recoverable), true, "the first failure keeps the old copy");

  const second = await updater.install({ confirmed: true });
  assert.equal(second.reason, "backup-failed");
  assert.equal(fs.existsSync(recoverable), true, "the second failure keeps the old copy");
  assert.equal(fs.readFileSync(recoverable, "utf8"), "old database");
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
});

test("an installer error is not swallowed by an in-flight check", async (t) => {
  const h = harness(t);
  const { updater, fake } = h.make("2026.12.3", {
    deps: { waitForInstallExit: () => new Promise(() => {}) },
  });
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);

  let releaseCheck;
  const gate = new Promise((resolve) => {
    releaseCheck = resolve;
  });
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    await gate;
    return { updateInfo: { version: "2026.12.2" } };
  };
  const background = updater.check({ manual: false });
  await flush();
  assert.equal(updater.getState().status, STATUS.READY);

  // quitAndInstall reports a real installer failure through the error event,
  // not through a promise the check owns.
  fake.api.quitAndInstall = () => {
    const error = new Error("installer spawn EACCES");
    queueMicrotask(() => fake.api.emit("error", error));
  };
  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "install-failed", "the installer error reaches the install");
  assert.match(answer.error, /EACCES/);
  assert.equal(updater.getState().status, STATUS.READY);

  releaseCheck();
  await background;
  assert.equal(updater.getState().status, STATUS.READY, "the stale check still writes nothing");
});

test("a manual retry after installer-missing starts a fresh check", async (t) => {
  const h = harness(t, { currentVersion: "2026.12.1" });
  const { updater, fake } = h.make("2026.12.3");
  await updater.check({ manual: true });
  fake.api.installerPath = path.join(h.root, "missing-installer.exe");

  let releaseStale;
  const staleGate = new Promise((resolve) => {
    releaseStale = resolve;
  });
  let checks = 0;
  fake.api.checkForUpdates = async () => {
    checks += 1;
    if (checks === 1) {
      await staleGate;
      return { updateInfo: { version: "2026.12.2" } };
    }
    return { updateInfo: { version: "2026.12.1" } };
  };
  const stale = updater.check({ manual: false });
  await flush();

  const missing = await updater.install({ confirmed: true });
  assert.equal(missing.reason, "installer-missing");
  assert.equal(updater.getState().status, STATUS.ERROR);

  const retry = updater.check({ manual: true });
  assert.notEqual(retry, stale, "a superseded check is not reused");
  releaseStale();
  const answer = await retry;
  assert.equal(answer.ok, true);
  assert.equal(checks, 2, "the retry calls checkForUpdates again");
  assert.notEqual(updater.getState().status, STATUS.CHECKING);
  assert.equal(updater.getState().status, STATUS.UP_TO_DATE);
  await stale;
});

test("a cleanup exception and a backup failure both leave the app quit-safe", async (t) => {
  const failedCleanup = harness(t, {
    cleanup: async () => {
      failedCleanup.flags.cleanupDone = true;
      throw new Error("stop failed");
    },
  });
  const first = failedCleanup.make();
  await first.updater.check({ manual: true });
  assert.equal((await first.updater.install({ confirmed: true })).reason, "install-failed");
  assert.deepEqual(failedCleanup.flags, { quitting: false, cleanupDone: false });
  assert.equal(first.updater.getState().status, STATUS.READY);

  const recovered = [];
  const h = harness(t, { onInstallAborted: (error) => recovered.push(error) });
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  const failingFs = {
    ...fs,
    copyFileSync() {
      throw new Error("disk full");
    },
  };
  const second = h.make("0.2.1", { deps: { fs: failingFs } });
  await second.updater.check({ manual: true });
  const answer = await second.updater.install({ confirmed: true });
  assert.equal(answer.reason, "backup-failed");
  assert.equal(answer.error, "disk full");
  assert.equal(second.updater.getState().status, STATUS.READY);
  assert.deepEqual(h.flags, { quitting: false, cleanupDone: false });
  assert.equal(fs.existsSync(path.join(h.userData, "space-db-backup.tmp")), false);
  assert.equal(recovered.length, 1);
  assert.equal(recovered[0].message, "disk full");
  assert.equal(
    second.fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("a Space-triggered update reads the Space's proxy feed with its ticket and restores the official feed", async (t) => {
  const h = harness(t);
  const installer = path.join(h.root, "Neha-Setup-0.2.1.exe");
  fs.writeFileSync(installer, "verified desktop installer");
  const digest = createHash("sha256").update(fs.readFileSync(installer)).digest("hex");
  const fake = fakeUpdater("0.2.1", { downloadedFile: installer });
  /** @type {any[]} */
  const feeds = [];
  fake.api.setFeedURL = (options) => feeds.push(options);
  fake.api.requestHeaders = null;
  const { updater } = h.make("0.2.1", { fake });
  const result = await updater.applySpaceUpdate({
    request_id: "update-1",
    target_version: "2027.1.1",
    manifest_path: "/api/computer/update/manifest",
    expected_sha256: digest,
    space_url: "https://space.example/",
    desktop_feed_ticket: "ticket-1",
  });
  assert.equal(result.ok, true);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.deepEqual(fake.calls, ["check", "download"]);
  assert.equal(feeds.length, 2);
  assert.equal(feeds[0].provider, "generic");
  // electron-updater treats the feed URL as a base directory; the trailing
  // slash is the endpoint builder's `{filename}` boundary.
  assert.equal(feeds[0].url, "https://space.example/api/computer/update/desktop/");
  assert.equal(feeds[0].requestHeaders.authorization, "Bearer ticket-1");
  assert.equal(feeds[1].provider, "github", "the packaged app's own feed goes back");
  assert.equal(fake.api.requestHeaders, null);
  assert.equal(
    h.logs.join("\n").includes("ticket-1"),
    false,
    "the ticket never reaches a log line",
  );

  // A bound request without a usable origin changes nothing and never leaks the
  // ticket over an unapproved origin.
  for (const request of [
    null,
    { space_url: "http://space.example", desktop_feed_ticket: "t", expected_sha256: digest },
    {
      space_url: "https://space.example/path",
      desktop_feed_ticket: "t",
      expected_sha256: digest,
    },
    {
      space_url: "https://user:pw@space.example",
      desktop_feed_ticket: "t",
      expected_sha256: digest,
    },
    { space_url: "file:///tmp", desktop_feed_ticket: "t", expected_sha256: digest },
  ]) {
    const refused = await updater.applySpaceUpdate(request);
    assert.equal(refused.ok, false, JSON.stringify(request));
  }
  assert.equal(feeds.length, 2);
  assert.equal(updater.getState().status, STATUS.READY);

  // Unbound requests from LAN http:// or empty/direct URLs fall back cleanly
  // to the official feed without touching the Space feed.
  for (const request of [
    {
      request_id: "update-lan-unbound",
      target_version: "2027.1.1",
      manifest_path: "/api/computer/update/manifest",
      space_url: "http://192.168.1.50:7337",
      desktop_feed_ticket: null,
      expected_sha256: null,
    },
    {
      request_id: "update-p2p-unbound",
      target_version: "2027.1.1",
      manifest_path: "/api/computer/update/manifest",
      space_url: null,
      desktop_feed_ticket: null,
      expected_sha256: null,
    },
  ]) {
    const unboundFallback = await updater.applySpaceUpdate(request);
    assert.equal(unboundFallback.ok, true, JSON.stringify(request));
    assert.equal(feeds.at(-1).provider, "github");
  }
  const feedsBeforeFallback = feeds.length;

  // A missing binding never switches electron-updater to the Space feed. It
  // performs the ordinary official check instead.
  const fallback = await updater.applySpaceUpdate({
    request_id: "update-2",
    target_version: "2027.1.1",
    manifest_path: "/api/computer/update/manifest",
    space_url: "https://space.example",
    desktop_feed_ticket: null,
    expected_sha256: null,
  });
  assert.equal(fallback.ok, true);
  assert.equal(feeds.length, feedsBeforeFallback + 1);
  assert.equal(feeds.at(-1).provider, "github");
  assert.equal(updater.getState().status, STATUS.READY);

  const unboundTicket = await updater.applySpaceUpdate({
    request_id: "update-3",
    target_version: "2027.1.1",
    manifest_path: "/api/computer/update/manifest",
    space_url: "https://space.example",
    desktop_feed_ticket: "unbound-ticket",
    expected_sha256: null,
  });
  assert.equal(unboundTicket.ok, true);
  assert.equal(feeds.at(-1).provider, "github");
  assert.equal(h.logs.join("\n").includes("unbound-ticket"), false);

  // A loopback Space over http is allowed, as the pairing rules allow it.
  const loopback = harness(t);
  const loopbackInstaller = path.join(loopback.root, "Neha-Setup-0.2.1.exe");
  fs.writeFileSync(loopbackInstaller, "loopback desktop installer");
  const loopbackDigest = createHash("sha256")
    .update(fs.readFileSync(loopbackInstaller))
    .digest("hex");
  const loopbackFake = fakeUpdater("0.2.1", { downloadedFile: loopbackInstaller });
  /** @type {any[]} */
  const loopbackFeeds = [];
  loopbackFake.api.setFeedURL = (options) => loopbackFeeds.push(options);
  const local = await loopback.make("0.2.1", { fake: loopbackFake }).updater.applySpaceUpdate({
    space_url: "http://127.0.0.1:7337",
    desktop_feed_ticket: "t",
    expected_sha256: loopbackDigest,
  });
  assert.equal(local.ok, true);
  assert.equal(loopbackFeeds[0].url, "http://127.0.0.1:7337/api/computer/update/desktop/");
});

test("a Space package with the wrong digest never becomes Ready or reaches quitAndInstall", async (t) => {
  const h = harness(t);
  const installer = path.join(h.root, "Neha-Setup-0.2.1.exe");
  fs.writeFileSync(installer, "installer bytes");
  const fake = fakeUpdater("0.2.1", { downloadedFile: installer });
  fake.api.setFeedURL = () => {};
  const { updater } = h.make("0.2.1", { fake });
  const answer = await updater.applySpaceUpdate({
    request_id: "update-1",
    target_version: "2027.1.1",
    manifest_path: "/api/computer/update/manifest",
    space_url: "https://space.example",
    desktop_feed_ticket: "ticket-1",
    expected_sha256: "00".repeat(32),
  });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "verification-failed");
  assert.equal(updater.getState().status, STATUS.ERROR);
  assert.equal(updater.getState().availableVersion, null);
  assert.equal((await updater.install({ confirmed: true })).ok, false);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  assert.equal(h.logs.join("\n").includes("ticket-1"), false);
});

test("a staged Space package is rehashed immediately before installation", async (t) => {
  const h = harness(t);
  const installer = path.join(h.root, "Neha-Setup-0.2.1.exe");
  fs.writeFileSync(installer, "installer bytes");
  const digest = createHash("sha256").update(fs.readFileSync(installer)).digest("hex");
  const fake = fakeUpdater("0.2.1", { downloadedFile: installer });
  fake.api.setFeedURL = () => {};
  const { updater } = h.make("0.2.1", { fake });
  assert.equal(
    (
      await updater.applySpaceUpdate({
        request_id: "update-1",
        target_version: "2027.1.1",
        manifest_path: "/api/computer/update/manifest",
        space_url: "https://space.example",
        desktop_feed_ticket: "ticket-1",
        expected_sha256: digest,
      })
    ).ok,
    true,
  );
  fs.writeFileSync(installer, "tampered after download");
  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "verification-failed");
  assert.equal(updater.getState().status, STATUS.ERROR);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("a Space-proxied Beta update keeps its Space feed, requestHeaders, arch filtering, and SHA verification across download()", async (t) => {
  const h = harness(t);
  const installer = path.join(h.root, "Neha-0.3.0-beta.1-mac-arm64.zip");
  fs.writeFileSync(installer, "beta space installer bytes");
  const digest = createHash("sha256").update(fs.readFileSync(installer)).digest("hex");
  const fake = fakeUpdater("0.3.0-beta.1", { downloadedFile: installer });
  /** @type {any[]} */
  const seenRequestHeaders = [];
  const origCheck = fake.api.checkForUpdates;
  fake.api.checkForUpdates = async () => {
    seenRequestHeaders.push(fake.api.requestHeaders ?? null);
    await origCheck();
    return {
      isUpdateAvailable: true,
      updateInfo: {
        version: "0.3.0-beta.1",
        // Dual-arch latest-mac.yml lists both arm64/x64 .zip and .dmg; Space
        // probing must only HEAD the host arch's .zip and never .dmg or x64.
        files: [
          { url: "Neha-0.3.0-beta.1-mac-arm64.zip" },
          { url: "Neha-0.3.0-beta.1-mac-arm64.dmg" },
          { url: "Neha-0.3.0-beta.1-mac-x64.zip" },
          { url: "Neha-0.3.0-beta.1-mac-x64.dmg" },
        ],
      },
    };
  };
  const origDownload = fake.api.downloadUpdate;
  fake.api.downloadUpdate = async () => {
    seenRequestHeaders.push(fake.api.requestHeaders ?? null);
    return origDownload();
  };
  /** @type {any[]} */
  const feeds = [];
  fake.api.setFeedURL = (options) => feeds.push(options);
  /** @type {string[]} */
  const headUrls = [];
  let headCalls = 0;
  const fetch = async (url, init) => {
    assert.equal(init.method, "HEAD");
    assert.equal(init.headers.authorization, "Bearer beta-ticket-1");
    headUrls.push(url);
    headCalls += 1;
    return {
      status: headCalls === 1 ? 202 : 200,
      headers: { get: (name) => (name === "retry-after" ? "1" : null) },
    };
  };
  const { updater } = h.make("0.3.0-beta.1", {
    fake,
    deps: { fetch, sleep: async () => {}, platform: "darwin", arch: "arm64" },
  });
  updater.setReceiveBeta(true);

  const offered = await updater.applySpaceUpdate({
    request_id: "beta-1",
    target_version: "0.3.0-beta.1",
    space_url: "https://space.example",
    desktop_feed_ticket: "beta-ticket-1",
    expected_sha256: digest,
  });
  assert.equal(offered.ok, true);
  assert.equal(updater.getState().status, STATUS.AVAILABLE);
  assert.equal(fake.api.requestHeaders, null, "requestHeaders cleared after check");

  // Clicking Download must re-apply requestHeaders, poll ONLY mac-arm64.zip
  // (202 -> 200), and verify SHA-256 before entering READY.
  const downloaded = await updater.download();
  assert.equal(downloaded.ok, true);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(headCalls, 2);
  assert.deepEqual(headUrls, [
    "https://space.example/api/computer/update/desktop/Neha-0.3.0-beta.1-mac-arm64.zip",
    "https://space.example/api/computer/update/desktop/Neha-0.3.0-beta.1-mac-arm64.zip",
  ]);
  assert.deepEqual(seenRequestHeaders, [
    { authorization: "Bearer beta-ticket-1" },
    { authorization: "Bearer beta-ticket-1" },
  ]);
  assert.equal(fake.api.requestHeaders, null, "requestHeaders cleared after download");
  assert.equal(feeds.at(-1).provider, "github", "official feed is restored afterwards");

  // A Beta Space download with a mismatched digest must fail with verification-failed.
  const bad = harness(t);
  const badInstaller = path.join(bad.root, "Neha-0.3.0-beta.2-mac-arm64.zip");
  fs.writeFileSync(badInstaller, "tampered beta bytes");
  const badFake = fakeUpdater("0.3.0-beta.2", { downloadedFile: badInstaller });
  badFake.api.setFeedURL = () => {};
  const badUp = bad.make("0.3.0-beta.2", {
    fake: badFake,
    deps: { platform: "darwin", arch: "arm64" },
  }).updater;
  badUp.setReceiveBeta(true);
  await badUp.applySpaceUpdate({
    request_id: "beta-bad",
    target_version: "0.3.0-beta.2",
    space_url: "https://space.example",
    desktop_feed_ticket: "beta-ticket-bad",
    expected_sha256: "00".repeat(32),
  });
  const badResult = await badUp.download();
  assert.equal(badResult.ok, false);
  assert.equal(badResult.reason, "verification-failed");
  assert.equal(badUp.getState().status, STATUS.ERROR);
});

test("a Space feed 404 is never misreported as up-to-date and an expired Space Beta ticket clears pendingSpaceFeed", async (t) => {
  // Space feed 404 during checkForUpdates must fail, not report UP_TO_DATE.
  const h404 = harness(t);
  const fake404 = fakeUpdater("0.2.1");
  fake404.api.setFeedURL = () => {};
  fake404.api.checkForUpdates = async () => {
    const err = Object.assign(new Error("HttpError: 404 Not Found"), { statusCode: 404 });
    throw err;
  };
  const up404 = h404.make("0.2.1", { fake: fake404 }).updater;
  const res404 = await up404.applySpaceUpdate({
    request_id: "space-404",
    target_version: "2027.1.1",
    space_url: "https://space.example",
    desktop_feed_ticket: "ticket-404",
    expected_sha256: "ab".repeat(32),
  });
  assert.equal(res404.ok, false);
  assert.equal(up404.getState().status, STATUS.ERROR);

  // A transient network timeout mentioning an https:// URL and "400 ms" must
  // NOT be mistaken for HTTP 400; pendingSpaceFeed stays intact and AVAILABLE
  // remains retryable.
  const hTransient = harness(t);
  const transientInstaller = path.join(hTransient.root, "Neha-0.3.0-beta.4-mac-arm64.zip");
  fs.writeFileSync(transientInstaller, "transient beta bytes");
  const transientDigest = createHash("sha256")
    .update(fs.readFileSync(transientInstaller))
    .digest("hex");
  const fakeTransient = fakeUpdater("0.3.0-beta.4", { downloadedFile: transientInstaller });
  /** @type {any[]} */
  const transientFeeds = [];
  fakeTransient.api.setFeedURL = (opts) => transientFeeds.push(opts);
  const origTransientCheck = fakeTransient.api.checkForUpdates;
  fakeTransient.api.checkForUpdates = async () => {
    await origTransientCheck();
    return {
      isUpdateAvailable: true,
      updateInfo: {
        version: "0.3.0-beta.4",
        files: [{ url: "Neha-0.3.0-beta.4-mac-arm64.zip" }],
      },
    };
  };
  let transientAttempts = 0;
  const origTransientDownload = fakeTransient.api.downloadUpdate;
  fakeTransient.api.downloadUpdate = async () => {
    transientAttempts += 1;
    if (transientAttempts === 1) {
      throw new Error(
        "GET https://space.example/api/computer/update/desktop/file.zip timed out after 400 ms",
      );
    }
    return origTransientDownload();
  };
  const upTransient = hTransient.make("0.3.0-beta.4", {
    fake: fakeTransient,
    deps: {
      fetch: async () => ({ status: 200, headers: { get: () => null } }),
      sleep: async () => {},
      platform: "darwin",
      arch: "arm64",
    },
  }).updater;
  upTransient.setReceiveBeta(true);
  await upTransient.applySpaceUpdate({
    request_id: "beta-transient",
    target_version: "0.3.0-beta.4",
    space_url: "https://space.example",
    desktop_feed_ticket: "transient-ticket",
    expected_sha256: transientDigest,
  });
  const firstTry = await upTransient.download();
  assert.equal(firstTry.ok, false);
  assert.equal(
    upTransient.getState().status,
    STATUS.AVAILABLE,
    "transient timeout mentioning 400 ms keeps AVAILABLE for retry",
  );
  transientFeeds.length = 0;
  const secondTry = await upTransient.download();
  assert.equal(secondTry.ok, true);
  assert.equal(upTransient.getState().status, STATUS.READY);
  assert.equal(
    transientFeeds.some((feed) => feed.provider === "generic"),
    true,
    "retry still uses the preserved Space feed",
  );

  // An expired Space Beta ticket (401/403 during download) clears
  // pendingSpaceFeed and exits AVAILABLE so retry checks the official feed.
  const hBeta = harness(t);
  const installer = path.join(hBeta.root, "Neha-0.3.0-beta.3-mac-arm64.zip");
  fs.writeFileSync(installer, "beta bytes");
  const digest = createHash("sha256").update(fs.readFileSync(installer)).digest("hex");
  const fakeBeta = fakeUpdater("0.3.0-beta.3", { downloadedFile: installer });
  /** @type {any[]} */
  const feeds = [];
  fakeBeta.api.setFeedURL = (opts) => feeds.push(opts);
  const origCheck = fakeBeta.api.checkForUpdates;
  fakeBeta.api.checkForUpdates = async () => {
    await origCheck();
    return {
      isUpdateAvailable: true,
      updateInfo: {
        version: "0.3.0-beta.3",
        files: [{ url: "Neha-0.3.0-beta.3-mac-arm64.zip" }],
      },
    };
  };
  const fetch401 = async () => ({ status: 401, headers: { get: () => null } });
  const upBeta = hBeta.make("0.3.0-beta.3", {
    fake: fakeBeta,
    deps: { fetch: fetch401, sleep: async () => {}, platform: "darwin", arch: "arm64" },
  }).updater;
  upBeta.setReceiveBeta(true);

  const offered = await upBeta.applySpaceUpdate({
    request_id: "beta-expired",
    target_version: "0.3.0-beta.3",
    space_url: "https://space.example",
    desktop_feed_ticket: "expired-ticket",
    expected_sha256: digest,
  });
  assert.equal(offered.ok, true);
  assert.equal(upBeta.getState().status, STATUS.AVAILABLE);

  const failedDownload = await upBeta.download();
  assert.equal(failedDownload.ok, false);
  assert.equal(failedDownload.reason, "download-failed");
  assert.equal(upBeta.getState().status, STATUS.ERROR);

  // Subsequent check + download uses the official feed, never re-sending the
  // expired Space ticket.
  feeds.length = 0;
  const officialCheck = await upBeta.check({ manual: true });
  assert.equal(officialCheck.ok, true);
  assert.equal(upBeta.getState().status, STATUS.AVAILABLE);
  const officialDownload = await upBeta.download();
  assert.equal(officialDownload.ok, true);
  assert.equal(upBeta.getState().status, STATUS.READY);
  assert.equal(
    feeds.some((feed) => feed.provider === "generic"),
    false,
    "expired Space feed must not be reused after clearing pendingSpaceFeed",
  );
});

test("parseNightlyVersion accepts only strict Nightly desktop versions", () => {
  assert.deepEqual(parseNightlyVersion("0.0.1-ci.gabcdef0"), { run: 1, sha: "abcdef0" });
  assert.deepEqual(parseNightlyVersion("0.0.65535-ci.g0123456789ab"), {
    run: 65535,
    sha: "0123456789ab",
  });
  for (const invalid of [
    "v0.0.1-ci.gabcdef0",
    "0.0.0-ci.gabcdef0",
    "0.0.01-ci.gabcdef0",
    "0.0.1-ci.gabcdef",
    "0.0.1-ci.gabcdef0123456",
    "0.0.1-ci.gABCDEF0",
    "0.0.1-nightly.gabcdef0",
    "2026.12.3",
    "0.0.1-ci.gabcdef0\n",
    "0.0.1-ci.gabcdef0 ",
    "",
    null,
    undefined,
    1,
  ]) {
    assert.equal(parseNightlyVersion(invalid), null, JSON.stringify(invalid));
  }
});

test("buildSupport enables Nightly only for a packaged generic https app-update.yml", (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  const file = path.join(resources, "app-update.yml");
  const app = { isPackaged: true, getVersion: () => "0.0.41-ci.gaaaaaaa" };
  const options = { resourcesPath: resources };

  assert.deepEqual(buildSupport(app, {}, null, options), {
    supported: false,
    reason: "nightly",
  });

  fs.writeFileSync(
    file,
    "provider: generic\nurl: https://updates.example/nightly\nupdaterCacheDirName: neha-updater\n",
  );
  assert.deepEqual(buildSupport(app, {}, null, options), {
    supported: true,
    reason: null,
    track: "nightly",
  });

  fs.writeFileSync(file, 'provider: "generic"\nurl: "https://updates.example/nightly"\n');
  assert.deepEqual(buildSupport(app, {}, null, options), {
    supported: true,
    reason: null,
    track: "nightly",
  });

  for (const [label, content] of [
    ["github provider", "provider: github\nowner: suraciii\nrepo: neha\n"],
    ["missing url", "provider: generic\n"],
    ["http url", "provider: generic\nurl: http://updates.example/nightly\n"],
    ["query", "provider: generic\nurl: https://updates.example/nightly?token=1\n"],
    ["fragment", "provider: generic\nurl: https://updates.example/nightly#frag\n"],
    ["credentials", "provider: generic\nurl: https://user:pass@updates.example/nightly\n"],
    ["malformed", "provider: generic\nurl https://updates.example/nightly\n"],
  ]) {
    fs.writeFileSync(file, content);
    assert.deepEqual(
      buildSupport(app, {}, null, options),
      { supported: false, reason: "nightly" },
      label,
    );
  }

  fs.rmSync(file);
  assert.deepEqual(buildSupport(app, {}, null, options), {
    supported: false,
    reason: "nightly",
  });
  fs.mkdirSync(file);
  assert.deepEqual(buildSupport(app, {}, null, options), {
    supported: false,
    reason: "nightly",
  });
  fs.rmSync(file, { recursive: true });

  assert.deepEqual(
    buildSupport({ isPackaged: false, getVersion: () => "0.0.41-ci.gaaaaaaa" }, {}, null, options),
    { supported: false, reason: "development" },
  );
  assert.deepEqual(
    buildSupport({ isPackaged: true, getVersion: () => "2026.12.3" }, {}, null, options),
    {
      supported: true,
      reason: null,
    },
  );
});

test("a packaged Nightly build checks every 6 hours and updates only to a higher Nightly run", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  const { updater, fake } = h.make("0.0.42-ci.gbbbbbbb", {
    deps: { resourcesPath: resources },
  });
  assert.equal(NIGHTLY_CHECK_INTERVAL_MS, 6 * 60 * 60 * 1000);
  assert.equal(CHECK_INTERVAL_MS, 12 * 60 * 60 * 1000);
  assert.equal(updater.getState().track, "nightly");
  assert.equal(updater.getState().nightlyRun, 41);
  assert.equal(updater.getState().releaseUrl, NIGHTLY_COMMITS_URL);

  updater.start();
  assert.deepEqual(h.clock.pending(), [FIRST_CHECK_MS]);
  assert.equal(fake.api.autoDownload, true);
  assert.equal(fake.api.autoInstallOnAppQuit, false);
  h.clock.advance(FIRST_CHECK_MS);
  await flush();
  assert.deepEqual(fake.calls, ["check", "download"]);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "0.0.42-ci.gbbbbbbb");
  assert.equal(updater.getState().nightlyRun, 42);
  assert.equal(updater.getState().releaseUrl, NIGHTLY_COMMITS_URL);
  assert.deepEqual(h.clock.pending(), [NIGHTLY_CHECK_INTERVAL_MS]);

  await updater.openReleaseNotes();
  assert.deepEqual(h.events.at(-1), ["openExternal", NIGHTLY_COMMITS_URL]);
});

test("a ready Nightly update installs only on restart through the existing transaction", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  const db = path.join(h.spaceHome, "spaces", "space-1", "db");
  fs.mkdirSync(db, { recursive: true });
  fs.writeFileSync(path.join(db, "neha.sqlite3"), "database");
  const { updater, fake } = h.make("0.0.42-ci.gbbbbbbb", {
    deps: { resourcesPath: resources },
  });
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(fake.api.autoInstallOnAppQuit, false);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
    "becoming ready never starts the installer",
  );

  const answer = await updater.install({ confirmed: true });
  assert.equal(answer.ok, true);
  assert.deepEqual(h.events, ["cleanup"]);
  assert.equal(
    fs.existsSync(path.join(h.userData, "space-db-backup", "spaces", "space-1", "neha.sqlite3")),
    true,
  );
  assert.deepEqual(fake.calls.at(-1), ["quitAndInstall", true, true]);
});

test("Nightly ignores same-run, older, CalVer, and malformed remote versions", async (t) => {
  for (const remote of [
    "0.0.41-ci.gaaaaaaa",
    "0.0.41-ci.gbbbbbbb",
    "0.0.40-ci.gaaaaaaa",
    "2026.12.3",
    "2027.1.0",
    "0.0.42-nightly.gbbbbbbb",
    "not-a-version",
  ]) {
    const h = harness(t, {
      currentVersion: "0.0.41-ci.gaaaaaaa",
      appVersion: "0.0.41-ci.gaaaaaaa",
    });
    const resources = path.join(h.root, "resources");
    fs.mkdirSync(resources);
    fs.writeFileSync(
      path.join(resources, "app-update.yml"),
      "provider: generic\nurl: https://updates.example/nightly\n",
    );
    const { updater, fake } = h.make(remote, { deps: { resourcesPath: resources } });
    const answer = await updater.check({ manual: true });
    assert.equal(answer.ok, true, remote);
    assert.equal(updater.getState().status, STATUS.UP_TO_DATE, remote);
    assert.equal(updater.getState().availableVersion, null, remote);
    assert.deepEqual(fake.calls, ["check"], remote);
    assert.equal((await updater.install({ confirmed: true })).ok, false, remote);
  }
});

test("a Nightly build keeps background autoDownload even with a persisted Beta preference", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  fs.writeFileSync(
    path.join(h.userData, "desktop-update.json"),
    JSON.stringify({ version: 1, dismissedVersion: null, receiveBeta: true }),
  );
  const { updater, fake } = h.make("0.0.42-ci.gbbbbbbb", {
    deps: { resourcesPath: resources },
  });
  assert.equal(fake.api.autoDownload, true);
  assert.equal(fake.api.allowPrerelease, false);
  await updater.check({ manual: false });
  assert.deepEqual(fake.calls, ["check", "download"]);
  assert.equal(updater.getState().status, STATUS.READY);
});

test("Nightly dismissal persists and a newer Nightly run clears it", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  const first = h.make("0.0.42-ci.gbbbbbbb", { deps: { resourcesPath: resources } });
  await first.updater.check({ manual: true });
  assert.equal(first.updater.dismiss().ok, true);
  assert.equal(first.updater.getState().dismissedVersion, "0.0.42-ci.gbbbbbbb");

  const restarted = h.make("0.0.42-ci.gbbbbbbb", { deps: { resourcesPath: resources } });
  assert.equal(restarted.updater.getState().dismissedVersion, "0.0.42-ci.gbbbbbbb");
  await restarted.updater.check({ manual: true });
  assert.equal(restarted.updater.getState().dismissedVersion, "0.0.42-ci.gbbbbbbb");

  const newer = h.make("0.0.43-ci.gccccccc", { deps: { resourcesPath: resources } });
  await newer.updater.check({ manual: true });
  assert.equal(newer.updater.getState().dismissedVersion, null);
});

test("a Nightly build ignores every Space-triggered update without changing state or feed", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  const fake = fakeUpdater("0.0.42-ci.gbbbbbbb");
  /** @type {any[]} */
  const feeds = [];
  fake.api.setFeedURL = (options) => feeds.push(options);
  fake.api.requestHeaders = null;
  const { updater } = h.make("0.0.42-ci.gbbbbbbb", {
    fake,
    deps: { resourcesPath: resources },
  });
  await updater.check({ manual: true });
  const readyState = updater.getState();
  const requests = [
    {
      request_id: "space-1",
      target_version: "2026.12.4",
      space_url: "https://space.example",
      desktop_feed_ticket: "ticket-secret",
      expected_sha256: "ab".repeat(32),
    },
    null,
    {
      space_url: "http://127.0.0.1:7337",
      desktop_feed_ticket: "ticket-secret",
      expected_sha256: "cd".repeat(32),
    },
  ];
  for (const request of requests) {
    const result = await updater.applySpaceUpdate(request);
    assert.equal(result.ok, true);
    assert.equal(result.ignored, true);
    assert.equal(result.reason, "nightly");
  }
  assert.deepEqual(updater.getState(), readyState);
  assert.deepEqual(fake.calls, ["check", "download"]);
  assert.deepEqual(feeds, []);
  assert.equal(fake.api.requestHeaders, null);
  assert.equal(h.logs.join("\n").includes("ticket-secret"), false);
});

test("an unsigned Nightly build fails closed and links to the release-channels docs", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const { updater, fake } = h.make("0.0.42-ci.gbbbbbbb");
  updater.start();
  assert.deepEqual(h.clock.pending(), []);
  assert.equal(updater.getState().supported, false);
  assert.equal(updater.getState().reason, "nightly");
  assert.equal(updater.getState().track, "nightly");
  const answer = await updater.check({ manual: true });
  assert.equal(answer.ok, false);
  assert.equal(answer.reason, "nightly");
  assert.match(answer.message, /unsigned nightly/i);
  assert.deepEqual(fake.calls, []);
  await updater.openReleaseNotes();
  assert.deepEqual(h.events.at(-1), ["openExternal", NIGHTLY_CHANNEL_URL]);
});

test("an unpackaged Nightly-version run stays a development build", async (t) => {
  const h = harness(t, {
    packaged: false,
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const { updater } = h.make("0.0.42-ci.gbbbbbbb");
  assert.equal(updater.getState().supported, false);
  assert.equal(updater.getState().reason, "development");
  assert.equal(updater.getState().track, "release");
  await updater.openReleaseNotes();
  assert.deepEqual(h.events.at(-1), ["openExternal", "https://github.com/suraciii/neha/releases"]);
});

test("buildSupport rejects non-CI versions on the nightly channel even with a generic feed", (t) => {
  const h = harness(t);
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  for (const version of ["0.0.0-ci.local", "0.2.0"]) {
    assert.deepEqual(
      buildSupport(
        { isPackaged: true, getVersion: () => version },
        { NEHA_DESKTOP_UPDATE_CHANNEL: "nightly" },
        null,
        { resourcesPath: resources },
      ),
      { supported: false, reason: "nightly" },
      version,
    );
  }
});

test("ERR_UPDATER_CHANNEL_FILE_NOT_FOUND is no update on official feeds but fails on Space feeds", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  const missingChannelError = Object.assign(new Error("Cannot find latest.yml"), {
    code: "ERR_UPDATER_CHANNEL_FILE_NOT_FOUND",
  });
  const { updater } = h.make("0.0.42-ci.gbbbbbbb", {
    deps: { resourcesPath: resources },
    updaterOptions: { checkError: missingChannelError },
  });
  assert.equal((await updater.check({ manual: true })).ok, true);
  assert.equal(updater.getState().status, STATUS.UP_TO_DATE);

  const silent = h.make("0.0.42-ci.gbbbbbbb", {
    deps: { resourcesPath: resources },
    updaterOptions: { checkError: missingChannelError },
  });
  assert.equal((await silent.updater.check({ manual: false })).ok, true);
  assert.equal(silent.updater.getState().status, STATUS.IDLE);

  const space = harness(t);
  const spaceFake = fakeUpdater("0.2.1", { checkError: missingChannelError });
  spaceFake.api.setFeedURL = () => {};
  const { updater: spaceUpdater } = space.make("0.2.1", { fake: spaceFake });
  const spaceResult = await spaceUpdater.applySpaceUpdate({
    request_id: "space-missing-channel",
    target_version: "2027.1.1",
    space_url: "https://space.example",
    desktop_feed_ticket: "ticket-missing",
    expected_sha256: "cd".repeat(32),
  });
  assert.equal(spaceResult.ok, false);
  assert.equal(spaceUpdater.getState().status, STATUS.ERROR);
});

test("setReceiveBeta during an in-flight check keeps autoDownload disabled until check settles", async (t) => {
  const h = harness(t, {
    currentVersion: "0.0.41-ci.gaaaaaaa",
    appVersion: "0.0.41-ci.gaaaaaaa",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://updates.example/nightly\n",
  );
  let releaseCheck;
  const gate = new Promise((resolve) => {
    releaseCheck = resolve;
  });
  let autoDownloadAtUpdateAvailable = null;
  const fake = fakeUpdater("0.0.41-ci.gbbbbbbb");
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    fake.api.emit("checking-for-update");
    await gate;
    autoDownloadAtUpdateAvailable = fake.api.autoDownload;
    const info = { version: "0.0.41-ci.gbbbbbbb" };
    fake.api.emit("update-available", info);
    return { updateInfo: info };
  };
  const { updater } = h.make("0.0.41-ci.gbbbbbbb", { fake, deps: { resourcesPath: resources } });

  const pending = updater.check({ manual: true });
  await flush();
  assert.equal(updater.getState().status, STATUS.CHECKING);
  assert.equal(fake.api.autoDownload, false);

  updater.setReceiveBeta(true);
  assert.equal(
    fake.api.autoDownload,
    false,
    "setReceiveBeta must not re-enable autoDownload while checkForUpdates is in flight",
  );

  releaseCheck();
  const result = await pending;
  assert.equal(result.ok, true);
  assert.equal(autoDownloadAtUpdateAvailable, false);
  assert.equal(updater.getState().status, STATUS.UP_TO_DATE);
  assert.deepEqual(fake.calls, ["check"]);
  assert.equal(fake.api.autoDownload, true, "finally restores autoDownload after check settles");
});

test("generic CDN release feed sets channel before allowDowngrade=false and restores generic feed after Space checks", async (t) => {
  const h = harness(t, {
    currentVersion: "2026.12.4",
    appVersion: "2026.12.4",
  });
  const resources = path.join(h.root, "resources");
  fs.mkdirSync(resources);
  fs.writeFileSync(
    path.join(resources, "app-update.yml"),
    "provider: generic\nurl: https://dl.example.com/releases/desktop\n",
  );

  // Simulate electron-updater's real `set channel` side effect, which sets
  // `this.allowDowngrade = true` unless `allowDowngrade = false` is assigned after.
  const fake = fakeUpdater("2026.12.5-beta.1");
  let channelValue = null;
  const observedChannelsAtCheck = [];
  const observedFeeds = [];
  Object.defineProperty(fake.api, "channel", {
    get() {
      return channelValue;
    },
    set(next) {
      channelValue = next;
      fake.api.allowDowngrade = true;
    },
    enumerable: true,
    configurable: true,
  });
  fake.api.setFeedURL = (options) => observedFeeds.push(options);
  fake.api.requestHeaders = null;
  const originalCheck = fake.api.checkForUpdates;
  fake.api.checkForUpdates = async () => {
    observedChannelsAtCheck.push({
      channel: fake.api.channel,
      allowDowngrade: fake.api.allowDowngrade,
      allowPrerelease: fake.api.allowPrerelease,
    });
    return originalCheck();
  };

  const { updater } = h.make("2026.12.5-beta.1", {
    fake,
    deps: { resourcesPath: resources },
  });
  assert.equal(fake.api.channel, "latest");
  assert.equal(fake.api.allowDowngrade, false, "channel setter must not leave allowDowngrade true");

  // Enabling Beta switches generic CDN channel to "beta" while keeping allowDowngrade false.
  assert.equal(updater.setReceiveBeta(true).ok, true);
  assert.equal(fake.api.channel, "beta");
  assert.equal(fake.api.allowDowngrade, false);

  // A Space-proxied check forces channel="latest" (Space serves latest*.yml only),
  // then restores the packaged generic CDN feed and channel="beta" afterward.
  const spaceCheck = await updater.applySpaceUpdate({
    space_url: "https://space.example.com",
    desktop_feed_ticket: "ticket-abc",
    expected_sha256: "a".repeat(64),
  });
  assert.equal(spaceCheck.ok, true);
  assert.deepEqual(observedChannelsAtCheck, [
    { channel: "latest", allowDowngrade: false, allowPrerelease: true },
  ]);
  assert.deepEqual(observedFeeds, [
    {
      provider: "generic",
      url: "https://space.example.com/api/computer/update/desktop/",
      requestHeaders: { authorization: "Bearer ticket-abc" },
    },
    {
      provider: "generic",
      url: "https://dl.example.com/releases/desktop",
    },
  ]);
  assert.equal(fake.api.channel, "beta", "official beta channel restored after Space check");
  assert.equal(fake.api.allowDowngrade, false, "allowDowngrade remains false after restore");
});

function makeSpaceUpdater(h, { version = "0.2.1", installerFile, deps = {} } = {}) {
  const fake = fakeUpdater(version, { downloadedFile: installerFile });
  fake.api.setFeedURL = () => {};
  fake.api.requestHeaders = null;
  const { updater } = h.make(version, { fake, deps });
  return { updater, fake };
}

async function stageSpaceReady(updater, digest, version = "0.2.1") {
  const staged = await updater.applySpaceUpdate({
    request_id: "stage-1",
    target_version: version,
    manifest_path: "/api/computer/update/manifest",
    expected_sha256: digest,
    space_url: "https://space.example",
    desktop_feed_ticket: "stage-ticket",
  });
  assert.equal(staged.ok, true);
  assert.equal(updater.getState().status, STATUS.READY);
}

function autoInstallRequest(digest, version = "0.2.1") {
  return {
    request_id: "update-auto",
    target_version: version,
    manifest_path: "/api/computer/update/manifest",
    expected_sha256: digest,
    space_url: "https://space.example",
    desktop_feed_ticket: "ticket-auto",
    auto_install: true,
  };
}

function installerFixture(h, contents) {
  const file = path.join(h.root, "Neha-Setup-0.2.1.exe");
  fs.writeFileSync(file, contents);
  return { file, digest: createHash("sha256").update(contents).digest("hex") };
}

test("a same-version ready Space update verifies its digest and installs directly through the pending marker", async (t) => {
  for (const [visible, restoreHidden] of [
    [true, false],
    [false, true],
  ]) {
    const h = harness(t);
    const installer = installerFixture(h, "verified desktop installer");
    const { updater, fake } = makeSpaceUpdater(h, {
      installerFile: installer.file,
      deps: {
        platform: "win32",
        execPath: path.join(h.root, "Neha.exe"),
        isMainWindowVisible: () => visible,
      },
    });
    await stageSpaceReady(updater, installer.digest);
    fake.calls.length = 0;
    const progress = [];
    const events = [];
    const ackCalls = [];
    const hooks = {
      progress: (update) => {
        progress.push(update);
        events.push(`progress:${update.stage}`);
      },
      waitForDesktopUpdateAck: (requestId, timeoutMs) => {
        events.push("ack");
        ackCalls.push([requestId, timeoutMs]);
        return Promise.resolve(true);
      },
    };
    const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), hooks);
    assert.equal(result.ok, true);
    assert.equal(
      fake.calls.some((call) => call === "download"),
      false,
      "no re-download",
    );
    assert.equal(
      fake.calls.some((call) => call === "check"),
      false,
      "no re-check",
    );
    const quits = fake.calls.filter((call) => Array.isArray(call) && call[0] === "quitAndInstall");
    assert.deepEqual(quits, [["quitAndInstall", true, true]]);
    assert.deepEqual(ackCalls, [["update-auto", 1500]]);
    assert.deepEqual(
      progress.map((entry) => entry.stage),
      ["verifying", "restarting"],
    );
    assert.deepEqual(events, ["progress:verifying", "ack", "progress:restarting"]);
    const pending = JSON.parse(fs.readFileSync(path.join(h.userData, PENDING_UPDATE_FILE), "utf8"));
    assert.equal(pending.fromVersion, "0.2.0");
    assert.equal(pending.toVersion, "0.2.1");
    assert.equal(pending.restoreHidden, restoreHidden);
    assert.equal(pending.source, "remote");
    assert.equal(typeof pending.ts, "number");
    assert.ok(Math.abs(Date.now() - pending.ts) < 60_000);
  }
});

test("a same-version ready Space update with a mismatched digest clears the stale package and downloads again", async (t) => {
  const h = harness(t);
  const stale = installerFixture(h, "stale desktop installer");
  const freshFile = path.join(h.root, "Neha-Setup-0.2.1-fresh.exe");
  fs.writeFileSync(freshFile, "fresh desktop installer");
  const freshDigest = createHash("sha256").update("fresh desktop installer").digest("hex");
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: stale.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
    },
  });
  await stageSpaceReady(updater, stale.digest);
  fake.calls.length = 0;
  fake.api.downloadUpdate = async () => {
    fake.calls.push("download");
    fake.api.emit("download-progress", { percent: 42.4 });
    fake.api.emit("download-progress", { percent: 42.49 });
    fake.api.emit("update-downloaded", { version: "0.2.1", downloadedFile: freshFile });
    return [freshFile];
  };
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(freshDigest), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, true);
  assert.equal(fake.calls.includes("check"), true);
  assert.equal(fake.calls.includes("download"), true);
  assert.equal(fs.existsSync(stale.file), false, "the stale staged package is removed");
  assert.deepEqual(
    progress.map((entry) => [entry.stage, entry.progress_pct]),
    [
      ["verifying", null],
      ["downloading", 0],
      ["downloading", 42],
      ["verifying", null],
      ["restarting", null],
    ],
  );
  const quit = fake.calls.find((call) => Array.isArray(call) && call[0] === "quitAndInstall");
  assert.deepEqual(quit, ["quitAndInstall", true, true]);
});

test("a non-writable install directory stops at ready and reports the permission message", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "missing-install-dir", "Neha.exe"),
    },
  });
  await stageSpaceReady(updater, installer.digest);
  fake.calls.length = 0;
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, false);
  assert.equal(result.status, STATUS.READY);
  assert.equal(result.reason, "permission");
  assert.equal(result.message, PERMISSION_REQUIRED_MESSAGE);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  assert.deepEqual(progress.at(-1), {
    stage: "failed",
    progress_pct: null,
    message: PERMISSION_REQUIRED_MESSAGE,
  });
  assert.equal(fs.existsSync(path.join(h.userData, PENDING_UPDATE_FILE)), false);
});

test("checkInstallDirWritable probes the Windows install directory and the macOS .app parent", (t) => {
  const h = harness(t);
  const programs = path.join(h.root, "Programs", "Neha");
  fs.mkdirSync(programs, { recursive: true });
  const windowsUpdater = h.make("0.2.1", {
    deps: {
      platform: "win32",
      execPath: path.join(programs, "Neha.exe"),
    },
  }).updater;
  assert.deepEqual(windowsUpdater.checkInstallDirWritable(), {
    writable: true,
    directory: programs,
  });
  assert.equal(
    fs.readdirSync(programs).some((name) => name.startsWith(".neha-update-probe-")),
    false,
    "the probe file is removed after a successful check",
  );

  const probes = [];
  const fakeFs = {
    ...fs,
    openSync: (file, flags, mode) => {
      probes.push({ file, flags, mode });
      throw Object.assign(new Error("EACCES: permission denied"), { code: "EACCES" });
    },
  };
  const macUpdater = h.make("0.2.1", {
    deps: {
      platform: "darwin",
      execPath: "/Applications/Neha.app/Contents/MacOS/Neha",
      fs: fakeFs,
      path: path.posix,
    },
  }).updater;
  assert.deepEqual(macUpdater.checkInstallDirWritable(), {
    writable: false,
    directory: "/Applications",
    reason: "EACCES: permission denied",
  });
  assert.equal(probes.length, 1);
  assert.equal(path.posix.dirname(probes[0].file), "/Applications");
  assert.match(path.basename(probes[0].file), /^\.neha-update-probe-/);
  assert.equal(probes[0].flags, "wx");
  assert.equal(probes[0].mode, 0o600);

  const fallbackUpdater = h.make("0.2.1", {
    deps: {
      platform: "darwin",
      execPath: "/opt/neha/bin/neha",
      fs: fakeFs,
      path: path.posix,
    },
  }).updater;
  assert.equal(fallbackUpdater.checkInstallDirWritable().directory, "/opt/neha/bin");
});

test("an auto-install Space update waits for active work to become idle before restarting", async (t) => {
  for (const field of ["activeActions", "remoteSession", "voiceCallActive"]) {
    const h = harness(t);
    const installer = installerFixture(h, "verified desktop installer");
    let busy = true;
    let sleeps = 0;
    const { updater, fake } = makeSpaceUpdater(h, {
      installerFile: installer.file,
      deps: {
        platform: "win32",
        execPath: path.join(h.root, "Neha.exe"),
        sleep: async (milliseconds) => {
          assert.equal(milliseconds, IDLE_POLL_MS);
          sleeps += 1;
          if (sleeps >= 2) busy = false;
        },
        localState: () => ({
          activeActions: field === "activeActions" && busy,
          remoteSession: field === "remoteSession" && busy,
          voiceCallActive: field === "voiceCallActive" && busy,
          spaceRunning: true,
          computerRunning: true,
        }),
      },
    });
    await stageSpaceReady(updater, installer.digest);
    fake.calls.length = 0;
    const progress = [];
    const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
      progress: (update) => progress.push(update),
    });
    assert.equal(result.ok, true, field);
    assert.equal(sleeps, 2, field);
    assert.equal(progress.filter((entry) => entry.stage === "waiting_for_idle").length, 1, field);
    assert.equal(
      progress.some((entry) => entry.stage === "failed"),
      false,
      field,
    );
    assert.equal(progress.at(-1).stage, "restarting", field);
    assert.equal(
      fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
      true,
      field,
    );
  }
});

test("an auto-install Space update gives up after 10 minutes of busy work and stays ready", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  const sleeps = [];
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
      sleep: async (milliseconds) => {
        sleeps.push(milliseconds);
      },
      localState: () => ({ activeActions: true }),
    },
  });
  await stageSpaceReady(updater, installer.digest);
  fake.calls.length = 0;
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, false);
  assert.equal(result.status, STATUS.READY);
  assert.equal(result.reason, "waiting-for-idle-timeout");
  assert.equal(result.message, IDLE_TIMEOUT_MESSAGE);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(sleeps.length, IDLE_POLL_LIMIT);
  assert.equal(
    sleeps.every((milliseconds) => milliseconds === IDLE_POLL_MS),
    true,
  );
  assert.equal(progress.filter((entry) => entry.stage === "waiting_for_idle").length, 1);
  assert.deepEqual(progress.at(-1), {
    stage: "failed",
    progress_pct: null,
    message: IDLE_TIMEOUT_MESSAGE,
  });
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  assert.equal(fs.existsSync(path.join(h.userData, PENDING_UPDATE_FILE)), false);
});

test("an auto-install Space update waits for the restart ack or its 1.5 second fallback", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
    },
  });
  await stageSpaceReady(updater, installer.digest);
  fake.calls.length = 0;
  const progress = [];
  const ackCalls = [];
  const updating = updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => progress.push(update),
    waitForDesktopUpdateAck: (requestId, timeoutMs) => {
      ackCalls.push([requestId, timeoutMs]);
      return new Promise((resolve) => h.clock.setTimeout(() => resolve(false), timeoutMs));
    },
  });
  for (
    let attempt = 0;
    attempt < 1000 && !progress.some((entry) => entry.stage === "restarting");
    attempt += 1
  ) {
    await flush();
  }
  assert.deepEqual(ackCalls, [["update-auto", 1500]]);
  assert.equal(progress.at(-1).stage, "restarting");
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
    "waits for the ack before installing",
  );
  assert.deepEqual(h.clock.pending(), [1500]);
  h.clock.advance(1500);
  const result = await updating;
  assert.equal(result.ok, true);
  const quit = fake.calls.find((call) => Array.isArray(call) && call[0] === "quitAndInstall");
  assert.deepEqual(quit, ["quitAndInstall", true, true]);
});

test("an auto-install Space update that finds no update reports failed and leaves the daemon free", async (t) => {
  const h = harness(t);
  const fake = fakeUpdater("0.2.1");
  fake.api.setFeedURL = () => {};
  fake.api.requestHeaders = null;
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    fake.api.emit("checking-for-update");
    return { isUpdateAvailable: false };
  };
  const { updater } = h.make("0.2.1", { fake });
  const progress = [];
  const result = await updater.applySpaceUpdate(
    {
      request_id: "update-auto",
      target_version: "0.2.1",
      manifest_path: "/api/computer/update/manifest",
      expected_sha256: null,
      space_url: null,
      desktop_feed_ticket: null,
      auto_install: true,
    },
    { progress: (update) => progress.push(update) },
  );
  assert.equal(result.ok, true);
  assert.equal(result.status, STATUS.UP_TO_DATE);
  assert.equal(updater.getState().status, STATUS.UP_TO_DATE);
  assert.deepEqual(progress, [
    {
      stage: "failed",
      progress_pct: null,
      message: "This Desktop is already up to date.",
    },
  ]);
});

test("an auto-install Space update reports a failed check and returns the failure", async (t) => {
  const h = harness(t);
  const fake = fakeUpdater("0.2.1", { checkError: new Error("network down") });
  fake.api.setFeedURL = () => {};
  fake.api.requestHeaders = null;
  const { updater } = h.make("0.2.1", { fake });
  const progress = [];
  const result = await updater.applySpaceUpdate(
    {
      request_id: "update-auto",
      target_version: "0.2.1",
      manifest_path: "/api/computer/update/manifest",
      expected_sha256: null,
      space_url: null,
      desktop_feed_ticket: null,
      auto_install: true,
    },
    { progress: (update) => progress.push(update) },
  );
  assert.equal(result.ok, false);
  assert.equal(result.error, "network down");
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
  assert.deepEqual(progress.at(-1), {
    stage: "failed",
    progress_pct: null,
    message: "network down",
  });
});

test("a Space-triggered update rejects reentry and blocks external checks during the idle wait", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  let busy = true;
  /** @type {(() => void) | null} */
  let releaseSleep = null;
  const sleepGate = new Promise((resolve) => {
    releaseSleep = resolve;
  });
  let sleepStarted = false;
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
      localState: () => ({ activeActions: busy, spaceRunning: true, computerRunning: true }),
      sleep: async () => {
        sleepStarted = true;
        await sleepGate;
        busy = false;
      },
    },
  });
  const feeds = [];
  fake.api.setFeedURL = (options) => feeds.push(options);
  fake.api.requestHeaders = null;
  await stageSpaceReady(updater, installer.digest);
  fake.calls.length = 0;
  feeds.length = 0;

  const firstProgress = [];
  const first = updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => firstProgress.push(update),
  });
  for (let attempt = 0; attempt < 1000 && !sleepStarted; attempt += 1) await flush();
  assert.equal(sleepStarted, true, "the update reached the idle wait");
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(
    feeds.at(-1)?.provider,
    "github",
    "the official feed is restored before the idle wait holds a Space ticket",
  );

  // A second Space request cannot enter while the first waits for idle.
  const secondProgress = [];
  const second = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => secondProgress.push(update),
  });
  assert.equal(second.ok, false);
  assert.match(second.message, /in progress/i);
  assert.equal(
    secondProgress.some((entry) => entry.stage === "restarting"),
    false,
  );

  // A background or manual check cannot touch state or reuse the Space feed.
  const external = await updater.check({ manual: true });
  assert.equal(external.ok, false);
  assert.match(external.message, /in progress/i);
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "0.2.1");
  assert.deepEqual(fake.calls, [], "no external check or download started during the wait");

  // The Beta switch is locked for the whole Space transaction.
  const toggle = updater.setReceiveBeta(true);
  assert.equal(toggle.ok, false);
  assert.equal(toggle.receiveBeta, false);
  assert.equal(updater.getState().receiveBeta, false);

  releaseSleep();
  const result = await first;
  assert.equal(result.ok, true);
  assert.equal(firstProgress.filter((entry) => entry.stage === "waiting_for_idle").length, 1);
  assert.equal(firstProgress.at(-1).stage, "restarting");
  const quits = fake.calls.filter((call) => Array.isArray(call) && call[0] === "quitAndInstall");
  assert.deepEqual(quits, [["quitAndInstall", true, true]]);
});

test("an auto-install Space update fails before restarting when the staged installer disappears during the wait", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  let busy = true;
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
      localState: () => ({ activeActions: busy }),
      sleep: async () => {
        busy = false;
        fs.unlinkSync(installer.file);
      },
    },
  });
  await stageSpaceReady(updater, installer.digest);
  fake.api.installerPath = installer.file;
  fake.calls.length = 0;
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, false);
  assert.equal(result.reason, "installer-missing");
  assert.equal(
    progress.some((entry) => entry.stage === "restarting"),
    false,
  );
  assert.deepEqual(progress.at(-1), {
    stage: "failed",
    progress_pct: null,
    message: "The downloaded installer is missing. Check for updates again.",
  });
  assert.equal(updater.getState().status, STATUS.ERROR);
  assert.equal(fs.existsSync(path.join(h.userData, PENDING_UPDATE_FILE)), false);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("an auto-install Space update re-verifies the staged package after the idle wait", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  let busy = true;
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
      localState: () => ({ activeActions: busy }),
      sleep: async () => {
        busy = false;
        fs.writeFileSync(installer.file, "tampered during the idle wait");
      },
    },
  });
  await stageSpaceReady(updater, installer.digest);
  fake.calls.length = 0;
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, false);
  assert.equal(result.reason, "verification-failed");
  assert.equal(
    progress.some((entry) => entry.stage === "restarting"),
    false,
  );
  assert.equal(progress.at(-1).stage, "failed");
  assert.match(progress.at(-1).message, /no longer matches/i);
  assert.equal(updater.getState().status, STATUS.ERROR);
  assert.equal(updater.getState().availableVersion, null);
  assert.equal(fs.existsSync(path.join(h.userData, PENDING_UPDATE_FILE)), false);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("a failed remote install removes the pending update marker it wrote", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
      cleanup: async () => {
        throw new Error("stop failed");
      },
    },
  });
  await stageSpaceReady(updater, installer.digest);
  fake.calls.length = 0;
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, false);
  assert.equal(progress.at(-1).stage, "failed");
  assert.equal(fs.existsSync(path.join(h.userData, PENDING_UPDATE_FILE)), false);
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("a Space request for a newer target never installs an older ready version", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "older ready installer");
  const { updater, fake } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
    },
  });
  await stageSpaceReady(updater, installer.digest, "0.2.1");
  fake.calls.length = 0;
  fake.api.checkForUpdates = async () => {
    fake.calls.push("check");
    fake.api.emit("checking-for-update");
    return { isUpdateAvailable: false };
  };
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest, "0.2.2"), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, false);
  assert.match(result.message, /not the requested 0\.2\.2/i);
  assert.equal(
    progress.some((entry) => entry.stage === "restarting"),
    false,
  );
  assert.equal(progress.at(-1).stage, "failed");
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(updater.getState().availableVersion, "0.2.1");
  assert.equal(
    fake.calls.some((call) => Array.isArray(call) && call[0] === "quitAndInstall"),
    false,
  );
});

test("macOS official downloads reuse downloadedUpdateHelper.file for a Space digest check", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "macOS official download");
  const applications = path.join(h.root, "Applications");
  fs.mkdirSync(applications, { recursive: true });
  const fake = fakeUpdater("0.2.1", { downloadedFile: installer.file });
  fake.api.setFeedURL = () => {};
  fake.api.requestHeaders = null;
  fake.api.downloadedUpdateHelper = { file: installer.file };
  const { updater } = h.make("0.2.1", {
    fake,
    deps: {
      platform: "darwin",
      execPath: path.join(applications, "Neha.app", "Contents", "MacOS", "Neha"),
    },
  });
  await updater.check({ manual: true });
  assert.equal(updater.getState().status, STATUS.READY);
  assert.equal(
    fake.api.installerPath,
    undefined,
    "MacUpdater has no installerPath getter; only the helper records the file",
  );
  fake.calls.length = 0;
  const progress = [];
  const result = await updater.applySpaceUpdate(autoInstallRequest(installer.digest, "0.2.1"), {
    progress: (update) => progress.push(update),
  });
  assert.equal(result.ok, true);
  assert.equal(
    fake.calls.some((call) => call === "check" || call === "download"),
    false,
    "the verified macOS download is reused instead of downloaded again",
  );
  assert.deepEqual(
    progress.map((entry) => entry.stage),
    ["verifying", "restarting"],
  );
  const quits = fake.calls.filter((call) => Array.isArray(call) && call[0] === "quitAndInstall");
  assert.deepEqual(quits, [["quitAndInstall", true, true]]);
});

function autoInstallSetup(t, options = {}) {
  const h = harness(t);
  const file = path.join(h.userData, "desktop-update.json");
  if (options.writePreference !== false) {
    fs.writeFileSync(
      file,
      JSON.stringify({
        version: 1,
        dismissedVersion: options.dismissedVersion ?? null,
        receiveBeta: false,
        autoInstall: options.autoInstall ?? true,
        autoInstallFailedVersion: options.autoInstallFailedVersion ?? null,
      }),
    );
  }
  let now = options.startNow ?? 0;
  const listeners = new Map();
  const powerMonitor =
    options.powerMonitor === undefined
      ? {
          idleTime: options.idleTime ?? 900,
          idleState: options.idleState ?? "active",
          getSystemIdleTime() {
            return this.idleTime;
          },
          getSystemIdleState() {
            return this.idleState;
          },
          on(event, callback) {
            listeners.set(event, callback);
          },
          removeListener(event) {
            listeners.delete(event);
          },
          emit(event) {
            listeners.get(event)?.();
          },
          listenerCount() {
            return listeners.size;
          },
        }
      : options.powerMonitor;
  const notifications = [];
  const { updater, fake } = h.make(options.remoteVersion ?? "0.2.1", {
    updaterOptions: options.updaterOptions,
    deps: {
      platform: "win32",
      execPath: options.execPath ?? path.join(h.root, "Neha.exe"),
      localState: options.localState ?? (() => ({})),
      isMainWindowVisible: options.isMainWindowVisible ?? (() => true),
      now: () => now,
      powerMonitor,
      notifyAutoInstall: (kind, version) => notifications.push({ kind, version }),
      ...options.deps,
    },
  });
  return {
    h,
    updater,
    fake,
    notifications,
    powerMonitor,
    file,
    advanceNow(milliseconds) {
      now += milliseconds;
    },
    setNow(value) {
      now = value;
    },
    async ready() {
      await updater.check({ manual: true });
      assert.equal(updater.getState().status, STATUS.READY);
    },
    async evaluate() {
      await updater.evaluateAutoInstall();
      await flush();
    },
    quitCalls() {
      return fake.calls.filter((call) => Array.isArray(call) && call[0] === "quitAndInstall");
    },
  };
}

test("automatic updates default off and keep the exit-install red line", (t) => {
  const h = harness(t);
  const { updater, fake } = h.make();
  assert.equal(updater.getState().autoInstall, false);
  assert.equal(updater.getState().autoInstallFailedVersion, null);
  assert.equal(updater.getState().autoInstallBlockedReason, null);
  assert.equal(fake.api.autoInstallOnAppQuit, false);

  // A malformed preference file falls back to the defaults.
  fs.writeFileSync(path.join(h.userData, "desktop-update.json"), "{not json");
  const broken = h.make();
  assert.equal(broken.updater.getState().autoInstall, false);
  assert.equal(broken.updater.getState().autoInstallFailedVersion, null);
});

test("setAutoInstall persists its choice and refuses to change mid-install or mid-Space-update", async (t) => {
  const setup = autoInstallSetup(t, { autoInstall: false });
  assert.equal(setup.updater.setAutoInstall(true).ok, true);
  assert.equal(setup.updater.getState().autoInstall, true);
  let saved = JSON.parse(fs.readFileSync(setup.file, "utf8"));
  assert.equal(saved.autoInstall, true);
  assert.equal(saved.autoInstallFailedVersion, null);
  assert.equal(setup.updater.setAutoInstall(false).ok, true);
  saved = JSON.parse(fs.readFileSync(setup.file, "utf8"));
  assert.equal(saved.autoInstall, false);

  // Recreate the updater from the saved preference.
  const restored = autoInstallSetup(t);
  assert.equal(restored.updater.getState().autoInstall, true);

  // A running install owns the setting.
  const installing = autoInstallSetup(t, {
    deps: { waitForInstallExit: () => new Promise(() => {}) },
  });
  await installing.ready();
  const pendingInstall = installing.updater.install({ confirmed: true });
  for (
    let attempt = 0;
    attempt < 100 && installing.updater.getState().status !== STATUS.INSTALLING;
    attempt += 1
  ) {
    await flush();
  }
  assert.equal(installing.updater.getState().status, STATUS.INSTALLING);
  const refused = installing.updater.setAutoInstall(false);
  assert.equal(refused.ok, false);
  assert.equal(refused.reason, "auto-install-busy");
  assert.equal(installing.updater.getState().autoInstall, true);
  void pendingInstall;
});

test("a Space-triggered update blocks changing the automatic-update setting", async (t) => {
  const h = harness(t);
  const installer = installerFixture(h, "verified desktop installer");
  let busy = true;
  let releaseSleep = null;
  const sleepGate = new Promise((resolve) => {
    releaseSleep = resolve;
  });
  let sleepStarted = false;
  const { updater } = makeSpaceUpdater(h, {
    installerFile: installer.file,
    deps: {
      platform: "win32",
      execPath: path.join(h.root, "Neha.exe"),
      localState: () => ({ activeActions: busy }),
      sleep: async () => {
        sleepStarted = true;
        await sleepGate;
        busy = false;
      },
    },
  });
  await stageSpaceReady(updater, installer.digest);
  const running = updater.applySpaceUpdate(autoInstallRequest(installer.digest), {});
  for (let attempt = 0; attempt < 1000 && !sleepStarted; attempt += 1) await flush();
  assert.equal(sleepStarted, true);
  const refused = updater.setAutoInstall(true);
  assert.equal(refused.ok, false);
  assert.equal(refused.reason, "update-in-progress");
  assert.equal(updater.getState().autoInstall, false);
  releaseSleep();
  await running;
});

test("auto install waits for the ten-minute startup grace period", async (t) => {
  const setup = autoInstallSetup(t);
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS - 1);
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), []);
  assert.equal(setup.updater.getState().status, STATUS.READY);
  assert.equal(fs.existsSync(path.join(setup.h.userData, PENDING_UPDATE_FILE)), false);

  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), [["quitAndInstall", true, true]]);
});

test("auto install writes the pending marker and reuses the safe install transaction", async (t) => {
  const setup = autoInstallSetup(t, { isMainWindowVisible: () => false });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), [["quitAndInstall", true, true]]);
  const pending = JSON.parse(
    fs.readFileSync(path.join(setup.h.userData, PENDING_UPDATE_FILE), "utf8"),
  );
  assert.equal(pending.fromVersion, "0.2.0");
  assert.equal(pending.toVersion, "0.2.1");
  assert.equal(pending.restoreHidden, true);
  assert.equal(pending.source, "auto");
  assert.equal(pending.ts, AUTO_INSTALL_STARTUP_GRACE_MS);
});

test("auto install requires the OS to be idle for ten minutes or locked", async (t) => {
  const active = autoInstallSetup(t, { idleTime: 599, idleState: "active" });
  await active.ready();
  active.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await active.evaluate();
  assert.deepEqual(active.quitCalls(), []);

  active.powerMonitor.idleState = "locked";
  await active.evaluate();
  assert.deepEqual(active.quitCalls(), [["quitAndInstall", true, true]]);

  const missing = autoInstallSetup(t, { powerMonitor: null });
  await missing.ready();
  missing.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await missing.evaluate();
  assert.deepEqual(missing.quitCalls(), []);
});

test("auto install waits while any Space has active work, remote viewing, or a voice call", async (t) => {
  let local = { activeActions: true };
  const setup = autoInstallSetup(t, { localState: () => local });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  for (const busy of [
    { activeActions: true },
    { remoteSession: true },
    { voiceCallActive: true },
  ]) {
    local = busy;
    await setup.evaluate();
    assert.deepEqual(setup.quitCalls(), [], JSON.stringify(busy));
  }
  local = {};
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), [["quitAndInstall", true, true]]);
});

test("auto install respects a skipped version and a failed version", async (t) => {
  const dismissed = autoInstallSetup(t, { dismissedVersion: "0.2.1" });
  await dismissed.ready();
  dismissed.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await dismissed.evaluate();
  assert.deepEqual(dismissed.quitCalls(), []);

  const failed = autoInstallSetup(t, { autoInstallFailedVersion: "0.2.1" });
  await failed.ready();
  failed.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await failed.evaluate();
  assert.deepEqual(failed.quitCalls(), []);
  assert.equal(failed.updater.getState().autoInstallFailedVersion, "0.2.1");
});

test("an unwritable install directory blocks auto install and notifies once per version", async (t) => {
  const setup = autoInstallSetup(t, {
    execPath: path.join(path.sep, "nonexistent-neha-update-probe-dir", "Neha.exe"),
  });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), []);
  assert.equal(setup.updater.getState().status, STATUS.READY);
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "permission");
  assert.deepEqual(setup.notifications, [{ kind: "permission", version: "0.2.1" }]);
});

test("a failed automatic install trips the version breaker, cleans the marker, and notifies once", async (t) => {
  const setup = autoInstallSetup(t, {
    deps: {
      cleanup: async () => {
        throw new Error("stop failed");
      },
    },
  });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), []);
  assert.equal(setup.updater.getState().autoInstallFailedVersion, "0.2.1");
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "failed");
  assert.equal(fs.existsSync(path.join(setup.h.userData, PENDING_UPDATE_FILE)), false);
  assert.deepEqual(setup.notifications, [{ kind: "failed", version: "0.2.1" }]);
  const saved = JSON.parse(fs.readFileSync(setup.file, "utf8"));
  assert.equal(saved.autoInstallFailedVersion, "0.2.1");

  // A second pass never retries the failed version.
  await setup.evaluate();
  assert.deepEqual(setup.notifications, [{ kind: "failed", version: "0.2.1" }]);
});

test("a newer ready version clears the failed-version breaker", async (t) => {
  const setup = autoInstallSetup(t, {
    remoteVersion: "0.2.2",
    autoInstallFailedVersion: "0.2.1",
  });
  assert.equal(setup.updater.getState().autoInstallFailedVersion, "0.2.1");
  await setup.ready();
  assert.equal(setup.updater.getState().autoInstallFailedVersion, null);
  assert.equal(setup.updater.getState().autoInstallBlockedReason, null);
  const saved = JSON.parse(fs.readFileSync(setup.file, "utf8"));
  assert.equal(saved.autoInstallFailedVersion, null);
});

test("a second cold start keeps the failed breaker when the same version becomes ready", async (t) => {
  const setup = autoInstallSetup(t, { autoInstallFailedVersion: "0.2.1" });
  assert.equal(setup.updater.getState().autoInstallFailedVersion, "0.2.1");
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "failed");

  await setup.ready();
  assert.equal(setup.updater.getState().availableVersion, "0.2.1");
  assert.equal(setup.updater.getState().autoInstallFailedVersion, "0.2.1");
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "failed");

  assert.equal(setup.updater.setAutoInstall(false).ok, true);
  assert.equal(setup.updater.getState().autoInstallBlockedReason, null);
  assert.equal(setup.updater.setAutoInstall(true).ok, true);
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "failed");
});

test("a malformed automatic-update pending marker never clears the persisted failed breaker", (t) => {
  for (const initialPending of [
    { source: "auto", fromVersion: "0.2.0" },
    { source: "auto", toVersion: "0.2.1" },
    { source: "auto", fromVersion: "0.2.0", toVersion: null },
    { source: "auto", fromVersion: "", toVersion: "0.2.1" },
    { source: "auto", fromVersion: "0.2.0", toVersion: "" },
  ]) {
    const h = harness(t);
    fs.writeFileSync(
      path.join(h.userData, "desktop-update.json"),
      JSON.stringify({ version: 1, autoInstall: true, autoInstallFailedVersion: "0.2.1" }),
    );
    const { updater } = h.make("0.2.1", {
      deps: {
        currentVersion: "0.2.0",
        notifyAutoInstall: () => {},
        initialPending,
      },
    });
    assert.equal(
      updater.getState().autoInstallFailedVersion,
      "0.2.1",
      JSON.stringify(initialPending),
    );
    assert.equal(
      updater.getState().autoInstallBlockedReason,
      "failed",
      JSON.stringify(initialPending),
    );
  }
});

test("a restored writable install directory clears the permission block even while busy", async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-update-permission-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const installDir = path.join(root, "install");
  let local = {};
  const setup = autoInstallSetup(t, {
    execPath: path.join(installDir, "Neha.exe"),
    localState: () => local,
  });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "permission");
  assert.deepEqual(setup.notifications, [{ kind: "permission", version: "0.2.1" }]);

  fs.mkdirSync(installDir, { recursive: true });
  local = { activeActions: true };
  await setup.evaluate();
  assert.equal(setup.updater.getState().autoInstallBlockedReason, null);
  assert.deepEqual(setup.quitCalls(), []);
  assert.equal(fs.existsSync(path.join(setup.h.userData, PENDING_UPDATE_FILE)), false);
});

test("a user quit during automatic install cleanup never trips the failure breaker", async (t) => {
  const setup = autoInstallSetup(t, {
    deps: {
      cleanup: async () => {
        setup.h.startUserQuit();
      },
    },
  });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), []);
  assert.equal(setup.updater.getState().autoInstallFailedVersion, null);
  assert.equal(setup.updater.getState().autoInstallBlockedReason, null);
  assert.deepEqual(setup.notifications, []);
  assert.equal(fs.existsSync(path.join(setup.h.userData, PENDING_UPDATE_FILE)), false);
  const saved = JSON.parse(fs.readFileSync(setup.file, "utf8"));
  assert.equal(saved.autoInstallFailedVersion, null);

  const quitting = autoInstallSetup(t);
  await quitting.ready();
  quitting.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  quitting.h.startUserQuit();
  await quitting.evaluate();
  assert.deepEqual(quitting.quitCalls(), []);
  assert.equal(quitting.updater.getState().autoInstallFailedVersion, null);
  assert.equal(quitting.updater.getState().autoInstallBlockedReason, null);
  assert.deepEqual(quitting.notifications, []);
});

test("a throwing local state stops auto install without an unhandled rejection", async (t) => {
  const setup = autoInstallSetup(t, {
    localState: () => {
      throw new Error("local state unavailable");
    },
  });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), []);
  assert.equal(setup.updater.getState().autoInstallFailedVersion, null);
  assert.equal(setup.updater.getState().autoInstallBlockedReason, null);
  assert.equal(fs.existsSync(path.join(setup.h.userData, PENDING_UPDATE_FILE)), false);
  assert.ok(setup.h.logs.some((line) => line.includes("could not read the local computer state")));
});

test("a rejected automatic install cleans the pending marker and records one failure", async (t) => {
  const setup = autoInstallSetup(t, {
    deps: {
      cleanup: async () => {
        throw new Error("stop failed");
      },
      setQuitState: () => {
        throw new Error("quit state unavailable");
      },
    },
  });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.equal(fs.existsSync(path.join(setup.h.userData, PENDING_UPDATE_FILE)), false);
  assert.equal(setup.updater.getState().autoInstallFailedVersion, "0.2.1");
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "failed");
  assert.deepEqual(setup.notifications, [{ kind: "failed", version: "0.2.1" }]);
  await setup.evaluate();
  assert.deepEqual(setup.notifications, [{ kind: "failed", version: "0.2.1" }]);
});

test("a failed pending marker write aborts the automatic install without tripping the breaker", async (t) => {
  const setup = autoInstallSetup(t);
  fs.mkdirSync(path.join(setup.h.userData, PENDING_UPDATE_FILE));
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  assert.deepEqual(setup.quitCalls(), []);
  assert.equal(setup.updater.getState().autoInstallFailedVersion, null);
  assert.equal(setup.updater.getState().autoInstallBlockedReason, null);
  assert.deepEqual(setup.notifications, []);
  assert.ok(
    setup.h.logs.some((line) => line.includes("could not write the pending update marker")),
  );
});

test("a permission notice never suppresses the later failure notice for the same version", async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "neha-update-notify-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));
  const installDir = path.join(root, "install");
  const setup = autoInstallSetup(t, {
    execPath: path.join(installDir, "Neha.exe"),
    deps: {
      cleanup: async () => {
        throw new Error("stop failed");
      },
    },
  });
  await setup.ready();
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  await setup.evaluate();
  await setup.evaluate();
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "permission");
  assert.equal(
    setup.h.logs.filter((line) => line.includes("install directory is not writable")).length,
    1,
  );
  assert.deepEqual(setup.notifications, [{ kind: "permission", version: "0.2.1" }]);

  fs.mkdirSync(installDir, { recursive: true });
  await setup.evaluate();
  assert.equal(setup.updater.getState().autoInstallBlockedReason, "failed");
  assert.deepEqual(setup.notifications, [
    { kind: "permission", version: "0.2.1" },
    { kind: "failed", version: "0.2.1" },
  ]);
});

test("the automatic installer polls every 60 seconds once ready", async (t) => {
  const setup = autoInstallSetup(t);
  setup.updater.start();
  setup.h.clock.advance(FIRST_CHECK_MS);
  await flush();
  assert.equal(setup.updater.getState().status, STATUS.READY);
  setup.setNow(AUTO_INSTALL_STARTUP_GRACE_MS);
  assert.ok(setup.h.clock.pending().includes(AUTO_INSTALL_POLL_MS - FIRST_CHECK_MS));
  setup.h.clock.advance(AUTO_INSTALL_POLL_MS - FIRST_CHECK_MS);
  await flush();
  await flush();
  assert.deepEqual(setup.quitCalls(), [["quitAndInstall", true, true]]);
});

test("an unsupported build never installs automatically even when the switch is on", async (t) => {
  const h = harness(t, { packaged: false });
  fs.writeFileSync(
    path.join(h.userData, "desktop-update.json"),
    JSON.stringify({ version: 1, autoInstall: true, autoInstallFailedVersion: null }),
  );
  const notifications = [];
  const { updater, fake } = h.make("0.2.1", {
    deps: {
      now: () => AUTO_INSTALL_STARTUP_GRACE_MS,
      powerMonitor: { getSystemIdleTime: () => 9999, getSystemIdleState: () => "locked" },
      notifyAutoInstall: (kind, version) => notifications.push([kind, version]),
    },
  });
  assert.equal(updater.getState().supported, false);
  assert.equal(updater.getState().autoInstall, true);
  assert.equal(updater.setAutoInstall(true).ok, true);
  updater.start();
  await updater.evaluateAutoInstall();
  assert.deepEqual(fake.calls, []);
  assert.deepEqual(notifications, []);
  assert.equal(updater.getState().status, STATUS.IDLE);
});

test("a restart after an automatic update records failure when the version did not change", (t) => {
  const h = harness(t);
  const notifications = [];
  const { updater } = h.make("0.2.1", {
    deps: {
      currentVersion: "0.2.0",
      notifyAutoInstall: (kind, version) => notifications.push([kind, version]),
      initialPending: {
        fromVersion: "0.2.0",
        toVersion: "0.2.1",
        restoreHidden: false,
        source: "auto",
        ts: 1,
      },
    },
  });
  assert.equal(updater.getState().autoInstallFailedVersion, "0.2.1");
  assert.equal(updater.getState().autoInstallBlockedReason, "failed");
  assert.deepEqual(notifications, [["failed", "0.2.1"]]);
  const saved = JSON.parse(fs.readFileSync(path.join(h.userData, "desktop-update.json"), "utf8"));
  assert.equal(saved.autoInstallFailedVersion, "0.2.1");
});

test("a restart after an automatic update clears the breaker when the version advanced", (t) => {
  const h = harness(t);
  fs.writeFileSync(
    path.join(h.userData, "desktop-update.json"),
    JSON.stringify({
      version: 1,
      autoInstall: true,
      autoInstallFailedVersion: "0.2.1",
    }),
  );
  const notifications = [];
  const { updater } = h.make("0.2.1", {
    deps: {
      notifyAutoInstall: (kind, version) => notifications.push([kind, version]),
      initialPending: {
        fromVersion: "0.1.0",
        toVersion: "0.2.1",
        restoreHidden: false,
        source: "auto",
        ts: 1,
      },
    },
  });
  assert.equal(updater.getState().autoInstallFailedVersion, null);
  assert.equal(updater.getState().autoInstallBlockedReason, null);
  assert.deepEqual(notifications, []);
  const saved = JSON.parse(fs.readFileSync(path.join(h.userData, "desktop-update.json"), "utf8"));
  assert.equal(saved.autoInstallFailedVersion, null);
});

test("a cold start on or past the failed version clears the stale auto-install breaker", (t) => {
  for (const currentVersion of ["0.2.1", "0.2.2"]) {
    for (const initialPending of [
      undefined,
      {
        fromVersion: "0.2.0",
        toVersion: currentVersion,
        restoreHidden: false,
        source: "remote",
        ts: 1,
      },
    ]) {
      const label = `${currentVersion} ${initialPending ? "remote" : "manual"}`;
      const h = harness(t, { currentVersion });
      const file = path.join(h.userData, "desktop-update.json");
      fs.writeFileSync(
        file,
        JSON.stringify({ version: 1, autoInstall: true, autoInstallFailedVersion: "0.2.1" }),
      );
      const notifications = [];
      const { updater } = h.make("0.2.1", {
        deps: {
          notifyAutoInstall: (kind, version) => notifications.push([kind, version]),
          ...(initialPending === undefined ? {} : { initialPending }),
        },
      });
      assert.equal(updater.getState().autoInstall, true, label);
      assert.equal(updater.getState().autoInstallFailedVersion, null, label);
      assert.equal(updater.getState().autoInstallBlockedReason, null, label);
      assert.deepEqual(notifications, [], label);
      const saved = JSON.parse(fs.readFileSync(file, "utf8"));
      assert.equal(saved.autoInstall, true, label);
      assert.equal(saved.autoInstallFailedVersion, null, label);
    }
  }
});

test("waking from sleep checks once after 30 seconds only when the check period elapsed", async (t) => {
  const setup = autoInstallSetup(t, { autoInstall: false });
  setup.updater.start();
  setup.h.clock.advance(FIRST_CHECK_MS);
  await flush();
  const initialChecks = setup.fake.calls.filter((call) => call === "check").length;
  assert.equal(initialChecks, 1);
  assert.equal(setup.powerMonitor.listenerCount(), 1);

  // A recent check suppresses the catch-up check.
  setup.advanceNow(60 * 60 * 1000);
  setup.powerMonitor.emit("resume");
  setup.h.clock.advance(RESUME_CHECK_DELAY_MS);
  await flush();
  assert.equal(setup.fake.calls.filter((call) => call === "check").length, 1);

  // After the full check period, resume waits 30 seconds and checks once.
  setup.advanceNow(CHECK_INTERVAL_MS);
  setup.powerMonitor.emit("resume");
  setup.h.clock.advance(RESUME_CHECK_DELAY_MS - 1);
  await flush();
  assert.equal(setup.fake.calls.filter((call) => call === "check").length, 1);
  setup.h.clock.advance(1);
  await flush();
  assert.equal(setup.fake.calls.filter((call) => call === "check").length, 2);

  setup.updater.stop();
  assert.equal(setup.powerMonitor.listenerCount(), 0);
});

test("the production updater sends automatic-update notifications through Electron Notification", () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-updater-notify-"));
  const shown = [];
  class FakeNotification {
    constructor(options) {
      this.options = options;
    }
    show() {
      shown.push(this.options);
    }
    static isSupported() {
      return true;
    }
  }
  try {
    const updater = createDesktopUpdater({
      app: { isPackaged: true, getVersion: () => "0.2.0" },
      env: {},
      fs,
      path,
      support: { supported: true, track: "release", reason: null },
      autoUpdater: fakeUpdater("0.2.1").api,
      electron: {
        Notification: FakeNotification,
        powerMonitor: {
          getSystemIdleTime: () => 0,
          getSystemIdleState: () => "active",
        },
        shell: { openExternal: async () => {} },
      },
      userDataDir: () => home,
      spaceHome: () => path.join(home, "space"),
      currentVersion: "0.2.0",
      locale: () => "en-US",
      appName: "Neha",
      log: () => {},
      initialPending: {
        fromVersion: "0.2.0",
        toVersion: "0.2.1",
        restoreHidden: false,
        source: "auto",
        ts: 1,
      },
    });
    assert.deepEqual(shown, [
      {
        title: "Neha update ready",
        body: "Automatic update to v0.2.1 failed. Restart to Update manually to retry.",
        silent: true,
      },
    ]);
    updater.dispose();
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});
