// Recovery for a Local Space whose saved database refused to open. The
// pre-update backup is copied in only after every service stops and the live
// files move into quarantine; a failed copy returns them. The renderer only
// ever receives a sanitized status, never a path or a raw reason.

const defaultFs = require("node:fs");
const defaultPath = require("node:path");
const { renameWithRetry } = require("./rename-file");
const { BACKUP_META_FILE, SPACE_ID_PATTERN } = require("./updater");

const QUARANTINE_DIR = "space-db-quarantine";
const BACKUP_DIRS = ["space-db-backup", "space-db-backup.old"];
const SQLITE_SUFFIXES = ["", "-wal", "-shm"];
const MANIFEST_FILE_PATTERN =
  /^(?:host\/host\.db|spaces\/[A-Za-z0-9_-]+\/neha\.sqlite3)(?:-wal|-shm)?$/;

/** @typedef {{ spaceRefused: true, spaceId: string, reason: string, error?: string }} LocalSpaceRefusal */
/** @typedef {{ refused: boolean, backupAvailable: boolean, backupTimeIso?: string, backupFromVersion?: string, hostRestore?: boolean, hostBackupMissing?: boolean, restoring: boolean, error?: string }} LocalRecoveryView */
/** @typedef {{ directoryReal: string, spaceId: string, spaceDirReal: string, hostDirReal: string, spaceSuffixes: string[], hostSuffixes: string[], timeIso: string, fromVersion?: string }} BackupInfo */

/** @param {unknown} value @returns {string | null} */
function safeSpaceId(value) {
  return typeof value === "string" && SPACE_ID_PATTERN.test(value) ? value : null;
}

/** @param {any} fs @param {string} dir @returns {string | null} */
function directoryReal(fs, dir) {
  try {
    return fs.statSync(dir).isDirectory() ? fs.realpathSync(dir) : null;
  } catch {
    return null;
  }
}

/** @param {any} fs @param {any} path @param {string} file @param {string} parentReal */
function realFile(fs, path, file, parentReal) {
  try {
    return fs.lstatSync(file).isFile() && fs.realpathSync(path.dirname(file)) === parentReal;
  } catch {
    return false;
  }
}

/** @param {any} fs @param {string} base @returns {string[] | null} */
function existingSuffixes(fs, base) {
  const found = [];
  for (const suffix of SQLITE_SUFFIXES) {
    let stat;
    try {
      stat = fs.lstatSync(`${base}${suffix}`);
    } catch (error) {
      if (/** @type {{ code?: string }} */ (error)?.code === "ENOENT") continue;
      return null;
    }
    if (!stat.isFile()) return null;
    found.push(suffix);
  }
  return found;
}

/** @param {any} fs @param {any} path @param {string} directory @param {string} directoryReal */
function readManifest(fs, path, directory, directoryReal) {
  const file = path.join(directory, BACKUP_META_FILE);
  if (!realFile(fs, path, file, directoryReal)) {
    return { state: fs.existsSync(file) ? "invalid" : "missing", manifest: null };
  }
  try {
    const manifest = JSON.parse(fs.readFileSync(file, "utf8"));
    if (manifest !== null && typeof manifest === "object" && !Array.isArray(manifest)) {
      return { state: "ok", manifest };
    }
  } catch {}
  return { state: "invalid", manifest: null };
}

/** Newest safe, complete backup; a manifest-less older backup stays eligible. */
/** @param {{ fs: any, path: any, userDataDir: string, spaceHome: string, spaceId: string }} options @returns {BackupInfo | null} */
function findBackup({ fs, path, userDataDir, spaceHome, spaceId }) {
  const id = safeSpaceId(spaceId);
  const userDataReal = directoryReal(fs, userDataDir);
  if (id === null || userDataReal === null) return null;
  /** @type {BackupInfo | null} */
  let best = null;
  for (const name of BACKUP_DIRS) {
    const directory = path.join(userDataDir, name);
    const directoryRealAt = path.join(userDataReal, name);
    try {
      if (
        !fs.lstatSync(directory).isDirectory() ||
        fs.realpathSync(directory) !== directoryRealAt
      ) {
        continue;
      }
    } catch {
      continue;
    }
    const manifestRead = readManifest(fs, path, directory, directoryRealAt);
    if (manifestRead.state === "invalid") continue;
    if (manifestRead.manifest !== null && manifestRead.manifest.spaceHome !== spaceHome) continue;

    const spaceDirReal = path.join(directoryRealAt, "spaces", id);
    const hostDirReal = path.join(directoryRealAt, "host");
    let spaceSuffixes = null;
    let hostSuffixes = null;
    let fromVersion;
    if (manifestRead.manifest !== null) {
      const manifest = manifestRead.manifest;
      if (!Array.isArray(manifest.files)) continue;
      const files = manifest.files;
      const declaredSafe = files.every((/** @type {unknown} */ entry) => {
        if (typeof entry !== "string" || !MANIFEST_FILE_PATTERN.test(entry)) return false;
        const parts = entry.split("/");
        const parentReal = path.join(directoryRealAt, ...parts.slice(0, -1));
        return realFile(fs, path, path.join(directoryRealAt, ...parts), parentReal);
      });
      if (!declaredSafe) continue;
      const spacePrefix = `spaces/${id}/neha.sqlite3`;
      const hostPrefix = "host/host.db";
      spaceSuffixes = SQLITE_SUFFIXES.filter((suffix) => files.includes(`${spacePrefix}${suffix}`));
      hostSuffixes = SQLITE_SUFFIXES.filter((suffix) => files.includes(`${hostPrefix}${suffix}`));
      if (
        typeof manifest.fromVersion === "string" &&
        /^\d+(?:\.\d+){1,3}(?:[-+][\w.-]+)?$/.test(manifest.fromVersion)
      ) {
        fromVersion = manifest.fromVersion;
      }
    } else {
      spaceSuffixes = existingSuffixes(fs, path.join(spaceDirReal, "neha.sqlite3"));
      hostSuffixes = existingSuffixes(fs, path.join(hostDirReal, "host.db"));
    }
    if (
      spaceSuffixes === null ||
      hostSuffixes === null ||
      !spaceSuffixes.includes("") ||
      (hostSuffixes.length > 0 && !hostSuffixes.includes(""))
    ) {
      continue;
    }
    const spaceBase = path.join(spaceDirReal, "neha.sqlite3");
    const filesExist =
      spaceSuffixes.every((suffix) => realFile(fs, path, `${spaceBase}${suffix}`, spaceDirReal)) &&
      hostSuffixes.every((suffix) =>
        realFile(fs, path, path.join(hostDirReal, `host.db${suffix}`), hostDirReal),
      );
    if (!filesExist) continue;
    let mtime;
    try {
      mtime = fs.statSync(spaceBase).mtime.toISOString();
    } catch {
      mtime = undefined;
    }
    const created = Date.parse(String(manifestRead.manifest?.createdAt ?? ""));
    const timeIso = Number.isNaN(created) ? mtime : new Date(created).toISOString();
    if (timeIso === undefined) continue;
    const candidate = {
      directoryReal: directoryRealAt,
      spaceId: id,
      spaceDirReal,
      hostDirReal,
      spaceSuffixes,
      hostSuffixes,
      timeIso,
      ...(fromVersion === undefined ? {} : { fromVersion }),
    };
    if (best === null || Date.parse(candidate.timeIso) > Date.parse(best.timeIso)) best = candidate;
  }
  return best;
}

/** `missing` only for an absent Host database or a definitely missing row. */
/** @param {{ fs: any, path: any, sqlite: any, spaceHome: string, spaceId: string }} options @returns {"ok" | "missing" | "unknown"} */
function hostSpaceState({ fs, path, sqlite, spaceHome, spaceId }) {
  const id = safeSpaceId(spaceId);
  if (id === null) return "unknown";
  const hostDb = path.join(spaceHome, "host", "host.db");
  let stat;
  try {
    stat = fs.lstatSync(hostDb);
  } catch (error) {
    return /** @type {{ code?: string }} */ (error)?.code === "ENOENT" ? "missing" : "unknown";
  }
  if (!stat.isFile() || typeof sqlite?.DatabaseSync !== "function") return "unknown";
  let database;
  try {
    database = new sqlite.DatabaseSync(hostDb, { readOnly: true });
    const row = database.prepare("SELECT 1 AS found FROM host_spaces WHERE id = ? LIMIT 1").get(id);
    return row === undefined ? "missing" : "ok";
  } catch {
    return "unknown";
  } finally {
    try {
      database?.close?.();
    } catch {}
  }
}

/** @type {any} */
let loadedSqlite;
/** @returns {any} */
function loadSqlite() {
  if (loadedSqlite !== undefined) return loadedSqlite;
  try {
    loadedSqlite = require("node:sqlite");
  } catch {
    loadedSqlite = null;
  }
  return loadedSqlite;
}

/** @param {unknown} error */
function messageOf(error) {
  return /** @type {{ message?: string }} */ (error)?.message || String(error);
}

/** @param {import("./shell-context").ShellDeps} deps */
function createLocalSpaceRecovery({ ctx, lib }) {
  const {
    fs = defaultFs,
    path = defaultPath,
    process,
    Date: Clock = Date,
    sleep = (/** @type {number} */ ms) => new Promise((resolve) => setTimeout(resolve, ms)),
    recoveryRenameAttempts = 5,
    sqlite = loadSqlite(),
  } = lib;
  /** @type {Promise<{ ok: boolean, code?: string }> | null} */
  let restoreTask = null;
  let temporaryIndex = 0;

  /** @returns {LocalSpaceRefusal | null} */
  function refusal() {
    const current = ctx.localSpaceRecovery;
    return current !== null && current.spaceRefused === true ? current : null;
  }

  /** @returns {BackupInfo | null} */
  function currentBackup() {
    const current = refusal();
    if (current === null) return null;
    return findBackup({
      fs,
      path,
      userDataDir: ctx.userDataDir(),
      spaceHome: ctx.spaceHome(),
      spaceId: current.spaceId,
    });
  }

  /** @param {BackupInfo} backup @returns {"none" | "host" | "missing"} */
  function hostPlan(backup) {
    if (
      hostSpaceState({ fs, path, sqlite, spaceHome: ctx.spaceHome(), spaceId: backup.spaceId }) !==
      "missing"
    ) {
      return "none";
    }
    return backup.hostSuffixes.includes("") ? "host" : "missing";
  }

  /** @returns {LocalRecoveryView} */
  function localRecoveryState() {
    const current = refusal();
    const restoring = restoreTask !== null;
    const backup = current === null ? null : currentBackup();
    /** @type {LocalRecoveryView} */
    const view = { refused: current !== null, backupAvailable: backup !== null, restoring };
    if (current !== null && current.error !== undefined) view.error = current.error;
    if (backup === null) return view;
    view.backupTimeIso = backup.timeIso;
    if (backup.fromVersion !== undefined) view.backupFromVersion = backup.fromVersion;
    if (!restoring) {
      const plan = hostPlan(backup);
      if (plan === "host") view.hostRestore = true;
      if (plan === "missing") view.hostBackupMissing = true;
    }
    return view;
  }

  /** @param {LocalSpaceRefusal | null} fallback @param {string} code */
  function failed(fallback, code) {
    const current = ctx.localSpaceRecovery;
    const target = current && current.spaceRefused === true ? current : fallback;
    if (target !== null) {
      target.error = code;
      ctx.localSpaceRecovery = target;
    }
    return { ok: false, code };
  }

  /** @param {BackupInfo} left @param {BackupInfo} right */
  function sameBackup(left, right) {
    return (
      left.directoryReal === right.directoryReal &&
      left.spaceId === right.spaceId &&
      left.timeIso === right.timeIso &&
      left.fromVersion === right.fromVersion &&
      left.spaceSuffixes.join() === right.spaceSuffixes.join() &&
      left.hostSuffixes.join() === right.hostSuffixes.join()
    );
  }

  /** @param {string} rootReal @param {string[]} segments @returns {string | null} */
  function ensureLiveDirectory(rootReal, segments) {
    let current = rootReal;
    for (const segment of segments) {
      const next = path.join(current, segment);
      try {
        if (!fs.lstatSync(next).isDirectory() || fs.realpathSync(next) !== next) return null;
      } catch (error) {
        if (/** @type {{ code?: string }} */ (error)?.code !== "ENOENT") return null;
        break;
      }
      current = next;
    }
    const target = path.join(rootReal, ...segments);
    try {
      fs.mkdirSync(target, { recursive: true });
      if (!fs.lstatSync(target).isDirectory() || fs.realpathSync(target) !== target) return null;
      return target;
    } catch {
      return null;
    }
  }

  /** @param {string} target */
  async function unlinkWithRetry(target) {
    for (let attempt = 0; ; attempt += 1) {
      try {
        fs.unlinkSync(target);
        return;
      } catch (error) {
        const code = /** @type {{ code?: string }} */ (error)?.code;
        const retryable = code === "EPERM" || code === "EBUSY";
        if (!retryable || attempt >= recoveryRenameAttempts - 1) throw error;
        await sleep(40 * 2 ** attempt);
      }
    }
  }

  /** @param {string} from @param {string} to */
  async function moveFile(from, to) {
    try {
      await renameWithRetry({ fs, from, to, attempts: recoveryRenameAttempts, sleep });
      return;
    } catch (error) {
      if (/** @type {{ code?: string }} */ (error)?.code !== "EXDEV") throw error;
    }
    temporaryIndex += 1;
    const temporary = `${to}.move-${process.pid}-${temporaryIndex}`;
    try {
      fs.copyFileSync(from, temporary);
      await renameWithRetry({
        fs,
        from: temporary,
        to,
        attempts: recoveryRenameAttempts,
        sleep,
      });
    } catch (error) {
      try {
        fs.rmSync(temporary, { force: true });
      } catch {}
      throw error;
    }
    await unlinkWithRetry(from);
  }

  /** @param {Array<{ live: string, quarantined: string }>} moved */
  async function rollback(moved) {
    for (const item of [...moved].reverse()) {
      try {
        if (!fs.existsSync(item.quarantined)) continue;
        fs.mkdirSync(path.dirname(item.live), { recursive: true });
        await moveFile(item.quarantined, item.live);
      } catch (error) {
        ctx.log("could not return quarantined Local Space data:", messageOf(error));
      }
    }
  }

  /** Moves live files into quarantine, then copies the backup in. */
  /** @param {{ backup: BackupInfo, restoreHost: boolean }} plan */
  async function stage({ backup, restoreHost }) {
    const userDataReal = directoryReal(fs, ctx.userDataDir());
    const liveRootReal = directoryReal(fs, ctx.spaceHome());
    if (userDataReal === null || liveRootReal === null) throw new Error("data root is unavailable");
    const liveSpaceDir = ensureLiveDirectory(liveRootReal, ["spaces", backup.spaceId, "db"]);
    const liveHostDir = restoreHost ? ensureLiveDirectory(liveRootReal, ["host"]) : null;
    if (liveSpaceDir === null || (restoreHost && liveHostDir === null)) {
      throw new Error("live data directory is unsafe");
    }
    const sets = [
      {
        liveDir: liveSpaceDir,
        backupDir: backup.spaceDirReal,
        base: "neha.sqlite3",
        suffixes: backup.spaceSuffixes,
      },
    ];
    if (restoreHost) {
      sets.push({
        liveDir: /** @type {string} */ (liveHostDir),
        backupDir: backup.hostDirReal,
        base: "host.db",
        suffixes: backup.hostSuffixes,
      });
    }
    for (const set of sets) {
      for (const suffix of set.suffixes) {
        if (!realFile(fs, path, path.join(set.backupDir, `${set.base}${suffix}`), set.backupDir)) {
          throw new Error("the backup is incomplete");
        }
      }
    }
    const root = path.join(userDataReal, QUARANTINE_DIR);
    fs.mkdirSync(root, { recursive: true });
    if (!fs.lstatSync(root).isDirectory() || fs.realpathSync(root) !== root) {
      throw new Error("the quarantine folder is unsafe");
    }
    const stamp = new Clock().toISOString().replace(/[:.]/g, "-");
    const quarantineDir = fs.mkdtempSync(path.join(root, `${stamp}-`));
    /** @type {Array<{ live: string, quarantined: string }>} */
    const moved = [];
    /** @type {string[]} */
    const created = [];
    try {
      for (const set of sets) {
        for (const suffix of SQLITE_SUFFIXES) {
          const live = path.join(set.liveDir, `${set.base}${suffix}`);
          let stat;
          try {
            stat = fs.lstatSync(live);
          } catch (error) {
            if (/** @type {{ code?: string }} */ (error)?.code === "ENOENT") continue;
            throw error;
          }
          if (!stat.isFile() || fs.realpathSync(path.dirname(live)) !== set.liveDir) {
            throw new Error("a live database file is unsafe");
          }
          const quarantined = path.join(quarantineDir, path.relative(liveRootReal, live));
          fs.mkdirSync(path.dirname(quarantined), { recursive: true });
          await moveFile(live, quarantined);
          moved.push({ live, quarantined });
        }
      }
      for (const set of sets) {
        for (const suffix of set.suffixes) {
          const source = path.join(set.backupDir, `${set.base}${suffix}`);
          if (!realFile(fs, path, source, set.backupDir)) throw new Error("the backup disappeared");
          const target = path.join(set.liveDir, `${set.base}${suffix}`);
          temporaryIndex += 1;
          const temporary = `${target}.restore-${process.pid}-${temporaryIndex}`;
          try {
            fs.copyFileSync(source, temporary);
            await renameWithRetry({
              fs,
              from: temporary,
              to: target,
              attempts: recoveryRenameAttempts,
              sleep,
            });
          } catch (error) {
            try {
              fs.rmSync(temporary, { force: true });
            } catch {}
            throw error;
          }
          created.push(target);
        }
      }
      // Check the restored copy, never the backup: SQLite may create sidecars.
      // A mismatched Host must not turn a restore into an empty first run.
      if (liveHostDir !== null && typeof sqlite?.DatabaseSync === "function") {
        for (const suffix of SQLITE_SUFFIXES) {
          if (!backup.hostSuffixes.includes(suffix))
            created.push(path.join(liveHostDir, `host.db${suffix}`));
        }
        const state = hostSpaceState({
          fs,
          path,
          sqlite,
          spaceHome: liveRootReal,
          spaceId: backup.spaceId,
        });
        if (state === "missing") {
          throw new Error("the restored Host does not contain the Local Space");
        }
        if (state === "unknown") {
          // A read-only probe can fail on a restored database that still
          // needs WAL recovery. The Local Space's own start verifies it.
          ctx.log("the restored Host database could not be checked before opening");
        }
      }
    } catch (error) {
      for (const file of created) {
        try {
          if (fs.existsSync(file)) await unlinkWithRetry(file);
        } catch {
          ctx.log("could not remove a partially restored Local Space file:", file);
        }
      }
      await rollback(moved);
      throw error;
    }
  }

  /** @param {unknown} rawConfirmation @returns {Promise<{ ok: boolean, code?: string }>} */
  function restoreLocalSpaceBackup(rawConfirmation) {
    if (restoreTask !== null) return restoreTask;
    const task = runRestore(rawConfirmation).finally(() => {
      if (restoreTask === task) restoreTask = null;
    });
    restoreTask = task;
    return task;
  }

  /** @param {unknown} rawConfirmation */
  async function runRestore(rawConfirmation) {
    const current = refusal();
    if (current === null) return { ok: false, code: "local_recovery.no_refusal" };
    if (ctx.quitting || ctx.desktopUpdater?.getState().status === "installing") {
      return { ok: false, code: "local_recovery.stop_failed" };
    }
    const snapshot = { ...current };
    delete current.error;
    const requested =
      /** @type {{ hostRestore?: unknown, backupTimeIso?: unknown, backupFromVersion?: unknown }} */ (
        rawConfirmation !== null && typeof rawConfirmation === "object" ? rawConfirmation : {}
      );
    const backup = currentBackup();
    if (backup === null) return failed(snapshot, "local_recovery.no_backup");
    if (
      requested.backupTimeIso !== backup.timeIso ||
      (requested.backupFromVersion ?? undefined) !== backup.fromVersion
    ) {
      return failed(snapshot, "local_recovery.backup_changed");
    }
    // An open during quarantine would create an empty database; ensureLocalSpace waits on this.
    let release = () => {};
    const barrier = new Promise((resolve) => {
      release = () => resolve(undefined);
    });
    ctx.localSpaceRestoreTask = barrier;
    let barrierHeld = true;
    const dropBarrier = () => {
      if (!barrierHeld) return;
      barrierHeld = false;
      if (ctx.localSpaceRestoreTask === barrier) ctx.localSpaceRestoreTask = null;
      release();
    };
    try {
      try {
        await ctx.quiesce();
      } catch (error) {
        ctx.log("the Local Space could not be stopped for recovery:", messageOf(error));
        return failed(snapshot, "local_recovery.stop_failed");
      }
      if (ctx.server || ctx.localSpaceTransitionsPending?.() === true) {
        return failed(snapshot, "local_recovery.stop_failed");
      }
      const latest = currentBackup();
      if (latest === null || !sameBackup(backup, latest)) {
        return failed(snapshot, "local_recovery.backup_changed");
      }
      const plan = hostPlan(latest);
      if (plan === "missing") return failed(snapshot, "local_recovery.host_backup_missing");
      if ((requested.hostRestore === true) !== (plan === "host")) {
        return failed(snapshot, "local_recovery.scope_changed");
      }
      ctx.log("restoring the Local Space from its pre-update backup");
      try {
        await stage({ backup: latest, restoreHost: plan === "host" });
      } catch (error) {
        ctx.log("the Local Space backup could not be restored:", messageOf(error));
        return failed(snapshot, "local_recovery.restore_failed");
      }
      dropBarrier();
      ctx.localUrl = null;
      ctx.localOrigin = null;
      ctx.localListening = undefined;
      ctx.localSpaceNeedsStart = false;
      // A quit that waited for the copy owns the next start; the app is exiting.
      if (ctx.quitting) return { ok: true };
      // An update took over while the copy ran. The restored data stays in
      // place, and the page keeps a clear state until the update finishes.
      if (ctx.desktopUpdater?.getState().status === "installing") {
        return failed(snapshot, "local_recovery.install_pending");
      }
      try {
        await ctx.openLocalSpace();
      } catch (error) {
        const refusedAgain =
          /** @type {{ spaceRefused?: unknown }} */ (error)?.spaceRefused === true;
        const code = refusedAgain ? "local_recovery.still_refused" : "local_recovery.start_failed";
        ctx.log("the Local Space did not open after restoring its backup:", messageOf(error));
        return failed(snapshot, code);
      }
      ctx.localSpaceRecovery = null;
      return { ok: true };
    } finally {
      dropBarrier();
      // Quiesce stopped every Space's Local Computer; bring the paired ones
      // back whether the restore succeeded or the person is still on this page.
      ctx.resumeComputerControllers?.();
    }
  }

  return { localRecoveryState, restoreLocalSpaceBackup };
}

module.exports = Object.assign(createLocalSpaceRecovery, {
  findBackup,
  hostSpaceState,
  safeSpaceId,
});
