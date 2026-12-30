// The Local Space recovery engine's five file-safety rules: path mapping, a
// full stop before any database work, synchronized quarantine of the database
// and its WAL/SHM siblings, rollback with the backup and quarantine kept, and
// the Host/Space consistency check with an explicitly confirmed scope.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const { DatabaseSync } = require("node:sqlite");

const { createTestShell } = require("./support/shell-harness");

const SPACE_ID = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
const OTHER_SPACE_ID = "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5c";
const REASON = "previous projection rebuild did not finish";
const BACKUP_TIME = "2026-12-01T10:30:00.000Z";
const BACKUP_VERSION = "2026.11.1";

function canonicalPath(target) {
  const tail = [];
  let cursor = path.resolve(target);
  while (!fs.existsSync(cursor)) {
    const parent = path.dirname(cursor);
    if (parent === cursor) return path.resolve(target);
    tail.unshift(path.basename(cursor));
    cursor = parent;
  }
  return path.join(fs.realpathSync(cursor), ...tail);
}

function pathsOf(main) {
  const userData = canonicalPath(main.ctx.userDataDir());
  const spaceHome = canonicalPath(main.ctx.spaceHome());
  return {
    userData,
    spaceHome,
    liveDir: path.join(spaceHome, "spaces", SPACE_ID, "db"),
    hostDb: path.join(spaceHome, "host", "host.db"),
    backupDir: path.join(userData, "space-db-backup"),
    backupOldDir: path.join(userData, "space-db-backup.old"),
    quarantineRoot: path.join(userData, "space-db-quarantine"),
  };
}

function writeFiles(root, files) {
  for (const [relative, content] of Object.entries(files)) {
    const file = path.join(root, relative);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
  }
}

function writeLive(main, space = { "": "live-main", "-wal": "live-wal", "-shm": "live-shm" }) {
  writeFiles(
    pathsOf(main).spaceHome,
    Object.fromEntries(
      Object.entries(space).map(([suffix, content]) => [
        path.join("spaces", SPACE_ID, "db", `neha.sqlite3${suffix}`),
        content,
      ]),
    ),
  );
}

function writeHostDb(file, ids) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.rmSync(file, { force: true });
  const database = new DatabaseSync(file);
  database.exec("PRAGMA synchronous = OFF;");
  database.exec("CREATE TABLE host_spaces (id TEXT PRIMARY KEY)");
  const insert = database.prepare("INSERT INTO host_spaces (id) VALUES (?)");
  for (const id of ids) insert.run(id);
  database.close();
}

function hostIds(file) {
  const database = new DatabaseSync(file, { readOnly: true });
  try {
    return database
      .prepare("SELECT id FROM host_spaces ORDER BY id")
      .all()
      .map((row) => row.id);
  } finally {
    database.close();
  }
}

function writeBackup(
  main,
  {
    dir = "space-db-backup",
    space = { "": "backup-main", "-wal": "backup-wal", "-shm": "backup-shm" },
    host = null,
    manifest = true,
    manifestFiles,
    manifestOverrides = {},
  } = {},
) {
  const backup = path.join(main.ctx.userDataDir(), dir);
  const files = [];
  for (const suffix of Object.keys(space)) {
    files.push(`spaces/${SPACE_ID}/neha.sqlite3${suffix}`);
  }
  writeFiles(
    backup,
    Object.fromEntries(
      Object.entries(space).map(([suffix, content]) => [
        path.join("spaces", SPACE_ID, `neha.sqlite3${suffix}`),
        content,
      ]),
    ),
  );
  if (host !== null) {
    for (const suffix of Object.keys(host)) {
      files.push(`host/host.db${suffix}`);
    }
    writeFiles(
      backup,
      Object.fromEntries(
        Object.entries(host).map(([suffix, content]) => [`host/host.db${suffix}`, content]),
      ),
    );
  }
  if (manifest) {
    writeFiles(backup, {
      "backup-meta.json": JSON.stringify({
        createdAt: BACKUP_TIME,
        fromVersion: BACKUP_VERSION,
        toVersion: "2026.12.1",
        spaceHome: main.ctx.spaceHome(),
        files: manifestFiles ?? files,
        ...manifestOverrides,
      }),
    });
  }
  return backup;
}

function recoveryShell(t, options = {}) {
  const main = createTestShell(t, options);
  const events = [];
  main.ctx.quiesce = async () => {
    events.push("quiesce");
  };
  main.ctx.openLocalSpace = async () => {
    events.push("open");
  };
  main.ctx.localSpaceRecovery = { spaceRefused: true, spaceId: SPACE_ID, reason: REASON };
  return { main, events };
}

function confirmationFor(state, hostRestore = state.hostRestore === true) {
  return {
    hostRestore,
    backupTimeIso: state.backupTimeIso,
    backupFromVersion: state.backupFromVersion,
  };
}

function readLive(main, suffix = "") {
  return fs.readFileSync(path.join(pathsOf(main).liveDir, `neha.sqlite3${suffix}`), "utf8");
}

function quarantineDirs(main) {
  const root = pathsOf(main).quarantineRoot;
  return fs.existsSync(root) ? fs.readdirSync(root).map((name) => path.join(root, name)) : [];
}

test("restores the backup after quiesce and quarantines the whole live triple", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeBackup(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  main.ctx.quiesce = async () => {
    events.push("quiesce");
    assert.equal(readLive(main), "live-main", "live files are untouched before quiesce");
    assert.equal(fs.existsSync(pathsOf(main).quarantineRoot), false);
    assert.notEqual(main.ctx.localSpaceRestoreTask, null, "opens wait while recovery runs");
  };
  main.ctx.openLocalSpace = async () => {
    events.push("open");
    assert.equal(readLive(main), "backup-main");
    assert.equal(readLive(main, "-wal"), "backup-wal");
    assert.equal(readLive(main, "-shm"), "backup-shm");
  };
  main.ctx.resumeComputerControllers = () => {
    events.push("resume");
  };

  const state = main.ctx.localRecoveryState();
  assert.deepEqual(state, {
    refused: true,
    backupAvailable: true,
    backupTimeIso: BACKUP_TIME,
    backupFromVersion: BACKUP_VERSION,
    restoring: false,
  });
  const serialized = JSON.stringify(state);
  for (const hidden of [
    REASON,
    SPACE_ID,
    pathsOf(main).spaceHome,
    pathsOf(main).userData,
    "space-db",
  ]) {
    assert.equal(serialized.includes(hidden), false, `${hidden} stays out of the status`);
  }

  const result = await main.ctx.restoreLocalSpaceBackup(confirmationFor(state));
  assert.deepEqual(result, { ok: true });
  assert.deepEqual(events, ["quiesce", "open", "resume"]);
  assert.equal(main.ctx.localSpaceRecovery, null);
  assert.equal(main.ctx.localSpaceRestoreTask, null);
  assert.equal(
    fs.readFileSync(path.join(pathsOf(main).backupDir, "spaces", SPACE_ID, "neha.sqlite3"), "utf8"),
    "backup-main",
    "the backup is never consumed",
  );
  const quarantined = quarantineDirs(main);
  assert.equal(quarantined.length, 1);
  const moved = path.join(quarantined[0], "spaces", SPACE_ID, "db");
  assert.equal(fs.readFileSync(path.join(moved, "neha.sqlite3"), "utf8"), "live-main");
  assert.equal(fs.readFileSync(path.join(moved, "neha.sqlite3-wal"), "utf8"), "live-wal");
  assert.equal(fs.readFileSync(path.join(moved, "neha.sqlite3-shm"), "utf8"), "live-shm");
  assert.deepEqual(hostIds(pathsOf(main).hostDb), [SPACE_ID]);
});

test("leaves no stale WAL or SHM behind when the backup has only the main database", async (t) => {
  const { main } = recoveryShell(t);
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main, { space: { "": "backup-main" } });

  const state = main.ctx.localRecoveryState();
  assert.equal(state.backupAvailable, true);
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.equal(readLive(main), "backup-main");
  for (const suffix of ["-wal", "-shm"]) {
    assert.equal(
      fs.existsSync(path.join(pathsOf(main).liveDir, `neha.sqlite3${suffix}`)),
      false,
      `a live ${suffix} must not remain beside the restored database`,
    );
  }
});

test("falls back to a manifest-less .old backup and reports its file time", async (t) => {
  const { main } = recoveryShell(t);
  writeLive(main, { "": "live-main" });
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  const backup = writeBackup(main, {
    dir: "space-db-backup.old",
    space: { "": "old-main" },
    manifest: false,
  });
  const file = path.join(backup, "spaces", SPACE_ID, "neha.sqlite3");
  const time = new Date("2026-11-20T08:00:00.000Z");
  fs.utimesSync(file, time, time);

  const state = main.ctx.localRecoveryState();
  assert.equal(state.backupAvailable, true);
  assert.equal(state.backupTimeIso, time.toISOString());
  assert.equal("backupFromVersion" in state, false);
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.equal(readLive(main), "old-main");
});

test("does not restore from a backup whose manifest names another data root or is incomplete", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeBackup(main, { manifestOverrides: { spaceHome: "/another/data/root" } });
  assert.equal(main.ctx.localRecoveryState().backupAvailable, false);
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup({ hostRestore: false }), {
    ok: false,
    code: "local_recovery.no_backup",
  });

  fs.rmSync(pathsOf(main).backupDir, { recursive: true, force: true });
  writeBackup(main, {
    space: { "": "backup-main" },
    manifestFiles: [`spaces/${SPACE_ID}/neha.sqlite3`, `spaces/${SPACE_ID}/neha.sqlite3-wal`],
  });
  assert.equal(main.ctx.localRecoveryState().backupAvailable, false);
  assert.deepEqual(events, [], "no service stopped and no file touched");
  assert.equal(readLive(main), "live-main");
});

test("does not restore through a symlinked backup directory", {
  skip: process.platform === "win32",
}, async (t) => {
  const { main } = recoveryShell(t);
  writeLive(main);
  const real = writeBackup(main, { dir: "real-backup", manifest: false });
  fs.symlinkSync(real, pathsOf(main).backupDir, "dir");
  assert.equal(main.ctx.localRecoveryState().backupAvailable, false);
});

test("rolls the quarantined files back when copying the backup fails", async (t) => {
  const failingFs = {
    ...fs,
    copyFileSync(from, to) {
      if (String(from).endsWith("-wal")) {
        const error = new Error("disk full");
        error.code = "ENOSPC";
        throw error;
      }
      return fs.copyFileSync(from, to);
    },
  };
  const { main, events } = recoveryShell(t, { fs: failingFs });
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  const result = await main.ctx.restoreLocalSpaceBackup(confirmationFor(state));
  assert.deepEqual(result, { ok: false, code: "local_recovery.restore_failed" });
  assert.deepEqual(events, ["quiesce"], "the restored Space is never started");
  assert.equal(readLive(main), "live-main");
  assert.equal(readLive(main, "-wal"), "live-wal");
  assert.equal(readLive(main, "-shm"), "live-shm");
  assert.equal(
    fs.readFileSync(path.join(pathsOf(main).backupDir, "spaces", SPACE_ID, "neha.sqlite3"), "utf8"),
    "backup-main",
  );
  assert.equal(quarantineDirs(main).length, 1, "the quarantine folder is kept");
  assert.equal(main.ctx.localSpaceRecovery.spaceRefused, true);
  assert.equal(main.ctx.localSpaceRecovery.error, "local_recovery.restore_failed");
});

test("refuses to touch files when a service is still running after quiesce", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);
  main.ctx.quiesce = async () => {
    events.push("quiesce");
    main.ctx.server = { pid: 9999 };
  };

  const state = main.ctx.localRecoveryState();
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), {
    ok: false,
    code: "local_recovery.stop_failed",
  });
  assert.deepEqual(events, ["quiesce"]);
  assert.equal(readLive(main), "live-main");
  assert.equal(quarantineDirs(main).length, 0);
});

test("returns the moved main database when the live WAL rename fails", async (t) => {
  let walPath = "";
  const lockedFs = {
    ...fs,
    renameSync(from, to) {
      if (from === walPath) {
        const error = new Error("file is busy");
        error.code = "EBUSY";
        throw error;
      }
      return fs.renameSync(from, to);
    },
  };
  const { main } = recoveryShell(t, {
    fs: lockedFs,
    lib: { sleep: async () => {}, recoveryRenameAttempts: 2 },
  });
  walPath = path.join(pathsOf(main).liveDir, "neha.sqlite3-wal");
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  const result = await main.ctx.restoreLocalSpaceBackup(confirmationFor(state));
  assert.deepEqual(result, { ok: false, code: "local_recovery.restore_failed" });
  assert.equal(readLive(main), "live-main", "the already-moved main file returned");
  assert.equal(readLive(main, "-wal"), "live-wal");
  assert.equal(readLive(main, "-shm"), "live-shm");
  assert.equal(quarantineDirs(main).length, 1);
});

test("retries a Windows-locked database rename before restoring", async (t) => {
  const sleeps = [];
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
  const { main } = recoveryShell(t, {
    fs: lockedFs,
    lib: {
      sleep: async (milliseconds) => sleeps.push(milliseconds),
      recoveryRenameAttempts: 3,
    },
  });
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.deepEqual(sleeps, [40, 80]);
  assert.equal(readLive(main), "backup-main");
});

test("restores the Host database only with a confirmed Host scope", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [OTHER_SPACE_ID]);
  const backup = writeBackup(main, { host: { "": "placeholder" } });
  fs.rmSync(path.join(backup, "host", "host.db"));
  writeHostDb(path.join(backup, "host", "host.db"), [SPACE_ID]);

  const state = main.ctx.localRecoveryState();
  assert.equal(state.hostRestore, true);
  const refused = await main.ctx.restoreLocalSpaceBackup({
    ...confirmationFor(state),
    hostRestore: false,
  });
  assert.deepEqual(refused, { ok: false, code: "local_recovery.scope_changed" });
  assert.deepEqual(events, ["quiesce"], "the scope check runs only after services stop");
  assert.deepEqual(hostIds(pathsOf(main).hostDb), [OTHER_SPACE_ID]);

  events.length = 0;
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.deepEqual(events, ["quiesce", "open"]);
  assert.deepEqual(hostIds(pathsOf(main).hostDb), [SPACE_ID]);
  const quarantined = quarantineDirs(main);
  assert.equal(quarantined.length, 1);
  assert.deepEqual(
    hostIds(path.join(quarantined[0], "host", "host.db")),
    [OTHER_SPACE_ID],
    "the replaced Host database is preserved in quarantine",
  );
});

test("a backup Host without the refused Space rolls both databases back", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [OTHER_SPACE_ID]);
  const backup = writeBackup(main, { host: { "": "placeholder" } });
  const host = path.join(backup, "host", "host.db");
  fs.rmSync(host);
  writeHostDb(host, []);

  const confirmation = confirmationFor(main.ctx.localRecoveryState());
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmation), {
    ok: false,
    code: "local_recovery.restore_failed",
  });
  assert.deepEqual(events, ["quiesce"]);
  assert.deepEqual(hostIds(pathsOf(main).hostDb), [OTHER_SPACE_ID]);
  assert.equal(readLive(main), "live-main");
  assert.equal(readLive(main, "-wal"), "live-wal");
});

test("keeps the Host database when it cannot be checked", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeFiles(pathsOf(main).spaceHome, { "host/host.db": "not a database" });
  writeBackup(main, { host: { "": "backup-host" } });

  const state = main.ctx.localRecoveryState();
  assert.equal(state.hostRestore, undefined);
  assert.equal(state.hostBackupMissing, undefined);
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.deepEqual(events, ["quiesce", "open"]);
  assert.equal(fs.readFileSync(pathsOf(main).hostDb, "utf8"), "not a database");
  assert.equal(
    fs.existsSync(path.join(quarantineDirs(main)[0], "host", "host.db")),
    false,
    "the unreadable Host database is left alone",
  );
});

test("refuses recovery when the Host is missing and the backup cannot restore it", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeBackup(main, { space: { "": "backup-main" } });

  const state = main.ctx.localRecoveryState();
  assert.equal(state.hostBackupMissing, true);
  assert.equal(state.hostRestore, undefined);
  assert.deepEqual(
    await main.ctx.restoreLocalSpaceBackup({
      ...confirmationFor(state),
      hostRestore: false,
    }),
    { ok: false, code: "local_recovery.host_backup_missing" },
  );
  assert.deepEqual(events, ["quiesce"], "no database file is touched");
  assert.equal(readLive(main), "live-main");
});

test("refuses a backup that changed after the page confirmed it", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  const backup = writeBackup(main);
  const state = main.ctx.localRecoveryState();
  const confirmation = confirmationFor(state);
  const metaPath = path.join(backup, "backup-meta.json");
  const meta = JSON.parse(fs.readFileSync(metaPath, "utf8"));
  meta.createdAt = "2026-12-02T00:00:00.000Z";
  fs.writeFileSync(metaPath, JSON.stringify(meta));

  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmation), {
    ok: false,
    code: "local_recovery.backup_changed",
  });
  assert.deepEqual(events, []);
  assert.equal(readLive(main), "live-main");
  assert.equal(main.ctx.localSpaceRecovery.spaceRefused, true);
});

test("refuses recovery when the Host need changes while services stop", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main, { host: { "": "backup-host" } });
  const state = main.ctx.localRecoveryState();
  assert.equal(state.hostRestore, undefined);
  const confirmation = confirmationFor(state);
  main.ctx.quiesce = async () => {
    events.push("quiesce");
    fs.rmSync(pathsOf(main).hostDb, { force: true });
  };

  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmation), {
    ok: false,
    code: "local_recovery.scope_changed",
  });
  assert.deepEqual(events, ["quiesce"]);
  assert.equal(readLive(main), "live-main");
});

test("quarantines and restores across devices when renameSync throws EXDEV", async (t) => {
  let exdevCount = 0;
  const crossDeviceFs = {
    ...fs,
    renameSync(from, to) {
      if (path.dirname(from) !== path.dirname(to)) {
        exdevCount += 1;
        const error = new Error("cross-device link");
        error.code = "EXDEV";
        throw error;
      }
      return fs.renameSync(from, to);
    },
  };
  const { main, events } = recoveryShell(t, { fs: crossDeviceFs });
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  const result = await main.ctx.restoreLocalSpaceBackup(confirmationFor(state));
  assert.deepEqual(result, { ok: true });
  assert.deepEqual(events, ["quiesce", "open"]);
  assert.equal(exdevCount, 3, "every cross-directory live move hit EXDEV");
  assert.equal(readLive(main), "backup-main");
  assert.equal(readLive(main, "-wal"), "backup-wal");
  assert.equal(readLive(main, "-shm"), "backup-shm");
  const movedDir = path.join(quarantineDirs(main)[0], "spaces", SPACE_ID, "db");
  assert.equal(fs.readFileSync(path.join(movedDir, "neha.sqlite3"), "utf8"), "live-main");
  assert.equal(fs.readFileSync(path.join(movedDir, "neha.sqlite3-wal"), "utf8"), "live-wal");
  assert.equal(fs.readFileSync(path.join(movedDir, "neha.sqlite3-shm"), "utf8"), "live-shm");
  assert.deepEqual(
    fs.readdirSync(movedDir).filter((name) => name.includes(".move-")),
    [],
    "no temporary move files remain in quarantine",
  );
});

test("rolls quarantined files back across devices when copy fails after EXDEV staging", async (t) => {
  let exdevCount = 0;
  let backupDir = "";
  const crossDeviceFailingFs = {
    ...fs,
    renameSync(from, to) {
      if (path.dirname(from) !== path.dirname(to)) {
        exdevCount += 1;
        const error = new Error("cross-device link");
        error.code = "EXDEV";
        throw error;
      }
      return fs.renameSync(from, to);
    },
    copyFileSync(from, to) {
      if (String(from).startsWith(backupDir) && String(from).endsWith("-wal")) {
        const error = new Error("disk full");
        error.code = "ENOSPC";
        throw error;
      }
      return fs.copyFileSync(from, to);
    },
  };
  const { main, events } = recoveryShell(t, { fs: crossDeviceFailingFs });
  backupDir = pathsOf(main).backupDir;
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  const result = await main.ctx.restoreLocalSpaceBackup(confirmationFor(state));
  assert.deepEqual(result, { ok: false, code: "local_recovery.restore_failed" });
  assert.deepEqual(events, ["quiesce"]);
  assert.equal(exdevCount, 6, "both staging and rollback hit EXDEV for all three files");
  assert.equal(readLive(main), "live-main");
  assert.equal(readLive(main, "-wal"), "live-wal");
  assert.equal(readLive(main, "-shm"), "live-shm");
  const movedDir = path.join(quarantineDirs(main)[0], "spaces", SPACE_ID, "db");
  assert.deepEqual(fs.readdirSync(movedDir), [], "quarantined files moved back cleanly");
  assert.deepEqual(
    fs.readdirSync(pathsOf(main).liveDir).filter((name) => name.includes(".move-")),
    [],
    "no temporary move files remain in live directory",
  );
});

test("restores a missing Host database when node:sqlite is unavailable", async (t) => {
  const { main, events } = recoveryShell(t, { lib: { sqlite: null } });
  writeLive(main);
  const backup = writeBackup(main, { host: { "": "placeholder" } });
  const backupHost = path.join(backup, "host", "host.db");
  fs.rmSync(backupHost);
  writeHostDb(backupHost, [SPACE_ID]);

  const state = main.ctx.localRecoveryState();
  assert.equal(state.hostRestore, true);
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.deepEqual(events, ["quiesce", "open"]);
  assert.equal(readLive(main), "backup-main");
  assert.deepEqual(hostIds(pathsOf(main).hostDb), [SPACE_ID]);
});

test("retries a Windows-locked unlink during a cross-device EXDEV move", async (t) => {
  const sleeps = [];
  let unlinkFailures = 0;
  const crossDeviceLockedFs = {
    ...fs,
    renameSync(from, to) {
      if (path.dirname(from) !== path.dirname(to)) {
        const error = new Error("cross-device link");
        error.code = "EXDEV";
        throw error;
      }
      return fs.renameSync(from, to);
    },
    unlinkSync(target) {
      if (String(target).endsWith("neha.sqlite3") && unlinkFailures < 2) {
        unlinkFailures += 1;
        const error = new Error("file is busy");
        error.code = "EBUSY";
        throw error;
      }
      return fs.unlinkSync(target);
    },
  };
  const { main } = recoveryShell(t, {
    fs: crossDeviceLockedFs,
    lib: {
      sleep: async (milliseconds) => sleeps.push(milliseconds),
      recoveryRenameAttempts: 3,
    },
  });
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.equal(unlinkFailures, 2);
  assert.deepEqual(sleeps, [40, 80]);
  assert.equal(readLive(main), "backup-main");
});

function writeWalHostBackup(main, { dir = "space-db-backup" } = {}) {
  const backup = path.join(main.ctx.userDataDir(), dir);
  writeFiles(backup, { [`spaces/${SPACE_ID}/neha.sqlite3`]: "backup-main" });
  const source = fs.mkdtempSync(path.join(main.home, "wal-host-"));
  const sourceDb = path.join(source, "host.db");
  const database = new DatabaseSync(sourceDb);
  database.exec("PRAGMA synchronous = OFF;");
  database.exec("PRAGMA journal_mode = WAL;");
  database.exec("PRAGMA wal_autocheckpoint = 0;");
  database.exec("CREATE TABLE host_spaces (id TEXT PRIMARY KEY)");
  database.prepare("INSERT INTO host_spaces (id) VALUES (?)").run(SPACE_ID);
  const hostDir = path.join(backup, "host");
  fs.mkdirSync(hostDir, { recursive: true });
  fs.copyFileSync(sourceDb, path.join(hostDir, "host.db"));
  fs.copyFileSync(`${sourceDb}-wal`, path.join(hostDir, "host.db-wal"));
  database.close();
  writeFiles(backup, {
    "backup-meta.json": JSON.stringify({
      createdAt: BACKUP_TIME,
      fromVersion: BACKUP_VERSION,
      toVersion: "2026.12.1",
      spaceHome: main.ctx.spaceHome(),
      files: [`spaces/${SPACE_ID}/neha.sqlite3`, "host/host.db", "host/host.db-wal"],
    }),
  });
  return backup;
}

test("restores a WAL-mode Host backup that has only a dirty WAL and no shared-memory file", async (t) => {
  const { main, events } = recoveryShell(t);
  writeLive(main, { "": "live-main" });
  writeWalHostBackup(main);
  main.ctx.openLocalSpace = async () => {
    events.push("open");
    assert.deepEqual(hostIds(pathsOf(main).hostDb), [SPACE_ID]);
  };

  const state = main.ctx.localRecoveryState();
  assert.equal(state.hostRestore, true);
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.deepEqual(events, ["quiesce", "open"]);
  assert.deepEqual(hostIds(pathsOf(main).hostDb), [SPACE_ID]);
});

test("keeps a restored WAL Host when the read-only probe cannot recover it", async (t) => {
  const sqlite = require("node:sqlite");
  class ReadOnlyRecoveryFailure extends sqlite.DatabaseSync {
    constructor(...args) {
      const options = args[1];
      if (options?.readOnly === true) {
        const error = new Error("attempt to write a readonly database");
        error.code = "ERR_SQLITE_ERROR";
        error.errcode = 264;
        throw error;
      }
      super(...args);
    }
  }
  const readOnlyRecoveryFailure = {
    DatabaseSync: ReadOnlyRecoveryFailure,
  };
  const { main, events } = recoveryShell(t, { lib: { sqlite: readOnlyRecoveryFailure } });
  writeLive(main, { "": "live-main" });
  writeWalHostBackup(main);
  main.ctx.openLocalSpace = async () => {
    events.push("open");
  };

  const state = main.ctx.localRecoveryState();
  assert.equal(state.hostRestore, true);
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), { ok: true });
  assert.deepEqual(events, ["quiesce", "open"]);
  assert.deepEqual(hostIds(pathsOf(main).hostDb), [SPACE_ID]);
  assert.equal(
    fs.readFileSync(path.join(pathsOf(main).backupDir, "spaces", SPACE_ID, "neha.sqlite3"), "utf8"),
    "backup-main",
  );
  assert.equal(quarantineDirs(main).length, 1);
  assert.match(main.logLines.join("\n"), /restored Host database could not be checked/);
});

test("retries a Windows-locked removal of restored files before rolling back", async (t) => {
  const sleeps = [];
  let unlinkAttempts = 0;
  let backupDir = "";
  let restoredFile = "";
  const lockedFs = {
    ...fs,
    copyFileSync(from, to) {
      if (String(from).startsWith(backupDir) && String(from).endsWith("-wal")) {
        const error = new Error("disk full");
        error.code = "ENOSPC";
        throw error;
      }
      return fs.copyFileSync(from, to);
    },
    unlinkSync(target) {
      if (target === restoredFile && unlinkAttempts < 2) {
        unlinkAttempts += 1;
        const error = new Error("file is busy");
        error.code = "EBUSY";
        throw error;
      }
      return fs.unlinkSync(target);
    },
  };
  const { main } = recoveryShell(t, {
    fs: lockedFs,
    lib: {
      sleep: async (milliseconds) => sleeps.push(milliseconds),
      recoveryRenameAttempts: 3,
    },
  });
  backupDir = pathsOf(main).backupDir;
  restoredFile = path.join(pathsOf(main).liveDir, "neha.sqlite3");
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  const result = await main.ctx.restoreLocalSpaceBackup(confirmationFor(state));
  assert.deepEqual(result, { ok: false, code: "local_recovery.restore_failed" });
  assert.equal(unlinkAttempts, 2);
  assert.deepEqual(sleeps, [40, 80]);
  assert.equal(readLive(main), "live-main");
  assert.equal(readLive(main, "-wal"), "live-wal");
  assert.equal(readLive(main, "-shm"), "live-shm");
});

test("an update that starts during the restore keeps the restored data and reports a clear state", async (t) => {
  let updaterStatus = "ready";
  const { main, events } = recoveryShell(t);
  main.ctx.desktopUpdater = { getState: () => ({ status: updaterStatus }) };
  main.ctx.quiesce = async () => {
    events.push("quiesce");
    updaterStatus = "installing";
  };
  writeLive(main);
  writeHostDb(pathsOf(main).hostDb, [SPACE_ID]);
  writeBackup(main);

  const state = main.ctx.localRecoveryState();
  assert.deepEqual(await main.ctx.restoreLocalSpaceBackup(confirmationFor(state)), {
    ok: false,
    code: "local_recovery.install_pending",
  });
  assert.deepEqual(events, ["quiesce"]);
  assert.equal(readLive(main), "backup-main");
  assert.equal(readLive(main, "-wal"), "backup-wal");
  assert.equal(readLive(main, "-shm"), "backup-shm");
  assert.equal(main.ctx.localSpaceRecovery.spaceRefused, true);
  assert.equal(main.ctx.localSpaceRecovery.error, "local_recovery.install_pending");
});
