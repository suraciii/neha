const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { createHash, randomBytes } = require("node:crypto");
const { spawnSync } = require("node:child_process");

/** The stable key of a Space URL, or null when the value is not a pure origin.
 *
 * Version 2 stores a Local Space's key without the random port its browser
 * hostname carries, so a restart still finds the same pairing. Every other
 * Space keeps its origin. The rule matches the CLI's `space_key`: a record
 * with userinfo, a path beyond `/`, a query, or a fragment is not a pairing
 * identity and is refused by the Rust reader too.
 */
function spaceKey(value) {
  if (typeof value !== "string" || value === "") return null;
  // An empty `?` or `#` survives URL normalization in `href` but not in
  // `search`/`hash`; the Rust reader sees a query or fragment either way.
  if (value.includes("?") || value.includes("#")) return null;
  let url;
  try {
    url = new URL(value);
  } catch {
    return null;
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") return null;
  // A Space reached over the network must use https; only this machine's
  // loopback may use http.
  if (url.protocol === "http:" && !isLoopbackHostname(url.hostname)) return null;
  if (url.username !== "" || url.password !== "") return null;
  if (url.pathname !== "/") return null;
  if (url.protocol === "http:" && /^neha-[0-9a-f]{16}\.localhost$/.test(url.hostname)) {
    return `http://${url.hostname}`;
  }
  return url.origin;
}

/** Whether a URL hostname names this machine's loopback. */
function isLoopbackHostname(hostname) {
  const host = hostname.replace(/^\[|\]$/g, "");
  return host === "127.0.0.1" || host === "::1" || host === "localhost" || host.endsWith(".localhost");
}

/** The Computer id one version 2 entry records for this key, if it is valid.
 *
 * The entry's URL must be a pure origin and the key derived from it must equal
 * the stored `space_key`; an inconsistent or malformed record is skipped, as
 * the CLI refuses to load it.
 */
function entryComputer(entry, expected) {
  if (typeof entry?.computer !== "string" || entry.computer.trim() === "") return null;
  if (typeof entry.space_key !== "string") return null;
  const key = spaceKey(entry.space_url);
  if (key === null || key !== entry.space_key) return null;
  return key === expected ? entry.computer : null;
}

/** The version 1 record's Computer id when its URL names this Space. */
function versionOneComputer(config, expected) {
  if (typeof config?.computer !== "string" || config.computer.trim() === "") return null;
  if (typeof config.space_url !== "string") return null;
  return spaceKey(config.space_url) === expected ? config.computer : null;
}

/** The paired Computer id, only when its pairing belongs to this Local Space.
 *
 * Reads both the version 1 single record and the version 2 `spaces` table, so
 * an existing desktop pairing keeps working after the CLI upgrades the file.
 */
function localComputerId(configFile, spaceUrl) {
  const expected = spaceKey(spaceUrl);
  if (expected === null) return null;
  try {
    const config = JSON.parse(fs.readFileSync(configFile, "utf8"));
    // Version 2 is the only version this build writes and reads. A version
    // this build does not know is refused whole, as the Rust reader does.
    if (config?.version === 2) {
      if (!Array.isArray(config.spaces)) return null;
      for (const entry of config.spaces) {
        const computer = entryComputer(entry, expected);
        if (computer !== null) return computer;
      }
      return null;
    }
    if (config?.version !== undefined) return null;
    return versionOneComputer(config, expected);
  } catch {
    return null;
  }
}

const PAIRINGS_VERSION = 2;
const PAIRING_CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const PAIRING_CODE_LENGTH = 8;
const PAIRING_DEVICE_LENGTH = 22;

function isPlainObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Reads one saved pairing record, keeping fields this build does not know.
 *
 * The stored `space_key` must be exactly the key the URL derives, as the Rust
 * reader refuses a version 2 file whose record disagrees. A version 1 record
 * has no key yet, so one is derived without moving its Space URL or Workspace.
 */
function pairingRecord(entry) {
  if (!isPlainObject(entry)) return null;
  const key = spaceKey(entry.space_url);
  if (key === null) return null;
  const stored = typeof entry.space_key === "string" ? entry.space_key.trim() : "";
  if (stored !== "" && stored !== key) return null;
  return {
    ...entry,
    space_key: key,
    space_url: new URL(entry.space_url).origin,
  };
}

/**
 * Reads the pairing table at `configFile`.
 *
 * Version 2 holds one record per Space. A version 1 file held a single object;
 * it is upgraded on read without moving its Workspace. A missing file is an
 * empty table, while an unreadable or inconsistent one is an error the caller
 * decides about: a query can ignore it, but a write must not replace a pairing
 * it cannot read.
 */
function readPairings(configFile) {
  const bytes = fs.readFileSync(configFile, "utf8");
  const body = JSON.parse(bytes);
  let entries;
  if (body?.version === PAIRINGS_VERSION) {
    if (!Array.isArray(body.spaces)) {
      throw new Error("the saved Computer configuration names no pairing");
    }
    entries = body.spaces;
  } else if (body?.version === undefined && typeof body?.space_url === "string") {
    entries = [body];
  } else if (body?.version !== undefined) {
    throw new Error(`the saved Computer configuration has version ${body.version}`);
  } else {
    throw new Error("the saved Computer configuration names no pairing");
  }
  const spaces = entries.map(pairingRecord);
  if (spaces.some((entry) => entry === null)) {
    throw new Error("the saved Computer configuration has an unusable pairing");
  }
  const seen = new Set();
  for (const entry of spaces) {
    if (seen.has(entry.space_key)) {
      throw new Error(`the saved Computer configuration pairs ${entry.space_key} twice`);
    }
    seen.add(entry.space_key);
  }
  return { version: PAIRINGS_VERSION, spaces };
}

/** Reads the pairing table, or an empty one when none is saved. */
function readPairingsOptional(configFile) {
  try {
    return readPairings(configFile);
  } catch (error) {
    if (error.code === "ENOENT") return { version: PAIRINGS_VERSION, spaces: [] };
    throw error;
  }
}

/** The record that names the same Space as `spaceUrl`, or null. */
function findPairing(configFile, spaceUrl) {
  const key = spaceKey(spaceUrl);
  if (key === null) return null;
  try {
    return readPairingsOptional(configFile).spaces.find((saved) => saved.space_key === key) ?? null;
  } catch {
    return null;
  }
}

/**
 * Replaces the pairing table atomically.
 *
 * The temporary file lives beside the target with mode 0600, is flushed, and is
 * renamed into place, so a crash leaves the previous table or the new one, never
 * a half-written secret.
 */
function writePairings(configFile, spaces) {
  const directory = path.dirname(configFile);
  fs.mkdirSync(directory, { recursive: true, mode: 0o700 });
  const document = {
    version: PAIRINGS_VERSION,
    spaces: spaces.map((entry) => {
      const record = pairingRecord(entry);
      if (record === null) throw new Error("a Computer pairing needs a usable Space URL");
      return record;
    }),
  };
  const temporary = path.join(
    directory,
    `.${path.basename(configFile)}.${process.pid}.${randomBytes(6).toString("hex")}.tmp`,
  );
  let descriptor;
  try {
    descriptor = fs.openSync(temporary, "wx", 0o600);
    fs.writeFileSync(descriptor, `${JSON.stringify(document, null, 2)}\n`);
    fs.fsyncSync(descriptor);
    fs.closeSync(descriptor);
    descriptor = undefined;
    fs.renameSync(temporary, configFile);
    try {
      fs.chmodSync(configFile, 0o600);
    } catch {}
  } catch (error) {
    if (descriptor !== undefined) {
      try { fs.closeSync(descriptor); } catch {}
    }
    try { fs.rmSync(temporary, { force: true }); } catch {}
    throw error;
  }
}

/** Records one pairing, replacing the record for the same Space key. */
function upsertPairing(configFile, config) {
  const record = pairingRecord(config);
  if (record === null) throw new Error("a Computer pairing needs a usable Space URL");
  const pairings = readPairingsOptional(configFile);
  const index = pairings.spaces.findIndex((saved) => saved.space_key === record.space_key);
  if (index >= 0) pairings.spaces[index] = record;
  else pairings.spaces.push(record);
  writePairings(configFile, pairings.spaces);
  return record;
}

/** Forgets the pairing for one Space and keeps every other Space. */
function removePairing(configFile, spaceUrl) {
  const key = spaceKey(spaceUrl);
  if (key === null) return false;
  let pairings;
  try {
    pairings = readPairingsOptional(configFile);
  } catch {
    return false;
  }
  const spaces = pairings.spaces.filter((saved) => saved.space_key !== key);
  if (spaces.length === pairings.spaces.length) return false;
  writePairings(configFile, spaces);
  return true;
}

/**
 * Points a saved pairing at the origin a Local Space serves now.
 *
 * A Local Space picks a new random port at every restart; its stable key is
 * unchanged, so the record keeps its Computer and token while `space_url`
 * follows the running Space.
 */
function refreshPairingSpaceUrl(configFile, spaceUrl) {
  const key = spaceKey(spaceUrl);
  if (key === null) return null;
  let pairings;
  try {
    pairings = readPairingsOptional(configFile);
  } catch {
    return null;
  }
  let refreshed = null;
  const spaces = pairings.spaces.map((saved) => {
    if (saved.space_key !== key) return saved;
    refreshed = {
      ...saved,
      space_key: key,
      space_url: new URL(spaceUrl).origin,
    };
    return refreshed;
  });
  if (refreshed === null) return null;
  writePairings(configFile, spaces);
  return refreshed;
}

/**
 * Moves the old desktop pairing for the Local Space onto its stable origin.
 *
 * Before the stable `http://neha-<hash>.localhost` key, the shell paired the
 * bundled Space at `http://127.0.0.1:<port>`. That record cannot match a later
 * start, so it is rewritten in place when exactly one loopback record names the
 * Local Space's Workspace and no canonical record exists yet.
 */
function migrateLocalPairing(configFile, spaceUrl, expectedWorkspace) {
  const canonical = spaceKey(spaceUrl);
  if (canonical === null || !/^http:\/\/neha-[0-9a-f]{16}\.localhost$/.test(canonical)) {
    return null;
  }
  let pairings;
  try {
    pairings = readPairingsOptional(configFile);
  } catch {
    return null;
  }
  if (pairings.spaces.some((saved) => saved.space_key === canonical)) return null;
  const workspace = path.resolve(expectedWorkspace);
  const candidates = pairings.spaces.filter((saved) => {
    let host;
    try {
      host = new URL(saved.space_url).hostname;
    } catch {
      return false;
    }
    if (!isLoopbackHostname(host)) return false;
    return (
      typeof saved.workspace === "string" && path.resolve(saved.workspace) === workspace
    );
  });
  if (candidates.length !== 1) return null;
  const migrated = {
    ...candidates[0],
    space_key: canonical,
    space_url: new URL(spaceUrl).origin,
  };
  writePairings(
    configFile,
    pairings.spaces.map((saved) => (saved === candidates[0] ? migrated : saved)),
  );
  return migrated;
}

/** The Workspace a saved pairing already names for this Space, or null. */
function pairingWorkspace(configFile, spaceUrl) {
  const saved = findPairing(configFile, spaceUrl);
  return typeof saved?.workspace === "string" && saved.workspace !== "" ? saved.workspace : null;
}

/**
 * A stable, readable, filesystem-safe directory name for one Space.
 *
 * The readable part keeps a path recognizable; the digest keeps two Spaces
 * whose readable parts collide in separate directories. It mirrors the CLI's
 * `workspace_slug` so both sides name one Space's default Workspace the same.
 */
function workspaceSlug(spaceKeyValue) {
  let readable = "";
  let separator = false;
  for (const character of String(spaceKeyValue)) {
    if (/[A-Za-z0-9]/.test(character)) {
      if (separator && readable !== "") readable += "-";
      separator = false;
      readable += character.toLowerCase();
    } else {
      separator = true;
    }
  }
  readable = readable.slice(0, 40).replace(/-+$/, "");
  const digest = createHash("sha256").update(String(spaceKeyValue)).digest("hex").slice(0, 16);
  return readable === "" ? `space-${digest}` : `${readable}-${digest}`;
}

/** Whether one resolved path is the other or sits below it, by path segment. */
function pathContains(parent, child) {
  const relative = path.relative(path.resolve(parent), path.resolve(child));
  return (
    relative === "" ||
    (relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative))
  );
}

/** Whether two Workspaces are the same directory or one contains the other. */
function pathsOverlap(left, right) {
  return pathContains(left, right) || pathContains(right, left);
}

/** A fresh 32-byte URL-safe secret, in the shape the Space accepts. */
function randomSecret() {
  return randomBytes(32).toString("base64url");
}

/** The name this machine reports to a Space, bounded and control-free. */
function machineName() {
  const raw = process.env.HOSTNAME || process.env.COMPUTERNAME || os.hostname() || "";
  const name = raw
    .replace(/[\u0000-\u001f\u007f]/g, "")
    .trim()
    .slice(0, 64);
  return name === "" ? "Computer" : name;
}

function pairingDevice(value) {
  return (
    typeof value === "string" &&
    value.length === PAIRING_DEVICE_LENGTH &&
    /^[A-Za-z0-9_-]+$/.test(value) &&
    Buffer.from(value, "base64url").length === 16
  );
}

function pairingCode(value) {
  return (
    typeof value === "string" &&
    value.length === PAIRING_CODE_LENGTH &&
    [...value].every((character) => PAIRING_CODE_ALPHABET.includes(character))
  );
}

async function pairingResponse(response, spaceUrl) {
  if (!response.ok) {
    throw new Error(`the Space at ${spaceUrl} answered ${response.status}`);
  }
  try {
    return await response.json();
  } catch {
    throw new Error("the Space did not answer with JSON");
  }
}

function pairingUrl(spaceUrl, suffix = "") {
  if (spaceKey(spaceUrl) === null) throw new Error("the Space URL is not usable");
  const base = String(spaceUrl).replace(/\/+$/, "");
  return new URL(`${base}/api/computers/pair${suffix}`).href;
}

/**
 * Starts a pairing code request for this machine.
 *
 * The machine generates and keeps the token and polling secret; the Space
 * stores their digests and answers with the device and code a signed-in User
 * approves. The request carries no session: a Hosted Space pairs a machine by
 * code, not by a credential the shell happens to hold.
 */
async function startRemotePairing(spaceUrl, { machine, workspace, token, pollSecret, fetchImpl = fetch }) {
  const started = await fetchImpl(pairingUrl(spaceUrl), {
    method: "POST",
    headers: { accept: "application/json", "content-type": "application/json" },
    body: JSON.stringify({ machine, workspace, token, poll_secret: pollSecret }),
    redirect: "error",
    signal: AbortSignal.timeout(30_000),
  });
  const body = await pairingResponse(started, spaceUrl);
  if (!pairingDevice(body?.device)) {
    throw new Error("the Space answered with an unusable pairing device");
  }
  if (!pairingCode(body?.code)) {
    throw new Error("the Space answered with an unusable pairing code");
  }
  const expiresIn = Number.isSafeInteger(body?.expires_in)
    ? Math.min(Math.max(body.expires_in, 1), 3600)
    : 900;
  const interval = Number.isSafeInteger(body?.interval)
    ? Math.min(Math.max(body.interval, 1), 60)
    : 2;
  return { device: body.device, code: body.code, expiresIn, interval };
}

/**
 * Polls one pairing.
 *
 * Returns `pending`, `approved` with the Computer id, or `gone` when the Space
 * forgot the pairing because its code expired or was replaced.
 */
async function pollRemotePairing(spaceUrl, device, pollSecret, { fetchImpl = fetch } = {}) {
  const response = await fetchImpl(pairingUrl(spaceUrl, `/${device}`), {
    method: "POST",
    headers: { accept: "application/json", "content-type": "application/json" },
    body: JSON.stringify({ secret: pollSecret }),
    redirect: "error",
    signal: AbortSignal.timeout(30_000),
  });
  if (response.status === 404) return { state: "gone" };
  const body = await pairingResponse(response, spaceUrl);
  if (body?.state === "pending") return { state: "pending" };
  if (body?.state === "approved") {
    if (typeof body.computer !== "string" || body.computer.trim() === "") {
      throw new Error("the Space answered with an unusable Computer identifier");
    }
    return { state: "approved", computer: body.computer };
  }
  throw new Error(`the Space answered a pairing poll with ${JSON.stringify(body?.state)}`);
}

const STATUS_TARGET = "neha::computer::status";

/** The ancestry of live Unix processes. A driver or shell can start a new
 * session, so a signal to the daemon's group alone does not reach them all. */
function processTable() {
  if (process.platform === "linux") {
    const rows = [];
    for (const entry of fs.readdirSync("/proc")) {
      if (!/^\d+$/.test(entry)) continue;
      try {
        const stat = fs.readFileSync(`/proc/${entry}/stat`, "utf8");
        // comm is parenthesized and may itself contain spaces and parentheses.
        const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
        rows.push({ pid: Number(entry), parent: Number(fields[1]), group: Number(fields[2]), start: fields[19] });
      } catch { /* A process may exit during the scan. */ }
    }
    return rows;
  }
  const result = spawnSync("/bin/ps", ["-axo", "pid=,ppid=,pgid=,lstart="], { encoding: "utf8", timeout: 1500 });
  if (result.status !== 0) throw new Error("could not inspect the process table");
  return result.stdout.trim().split("\n").map(line => {
    const [pid, parent, group, ...start] = line.trim().split(/\s+/);
    return { pid: Number(pid), parent: Number(parent), group: Number(group), start: start.join(" ") };
  });
}

function killDaemonGroups(pid, log) {
  const kill = id => {
    try { process.kill(id, "SIGKILL"); } catch (error) {
      if (error.code !== "ESRCH") log("could not stop a Local Computer process:", error.message);
    }
  };
  try {
    const rows = processTable();
    const descendants = [];
    const owned = new Set([pid]);
    for (const parent of owned) {
      for (const row of rows) {
        if (row.parent !== parent || owned.has(row.pid)) continue;
        owned.add(row.pid);
        descendants.push(row);
      }
    }
    // Signal descendants before their parents can leave them orphaned. Only
    // target a group through its own observed leader, never a shared parent group.
    if (descendants.length) {
      const current = new Map(processTable().map(row => [row.pid, row]));
      for (const row of descendants.reverse()) {
        const now = current.get(row.pid);
        if (now?.start !== row.start || now?.parent !== row.parent) continue;
        if (now.group === row.pid) kill(-row.pid);
        kill(row.pid);
      }
    }
  } catch (error) { log("could not inspect Local Computer descendants:", error.message); }
  kill(-pid);
  kill(pid);
}

/** Reads only status records from the desktop-managed daemon's JSON stderr. */
function localComputerStatus(line) {
  let record;
  try { record = JSON.parse(line); } catch { return null; }
  if (record?.target !== STATUS_TARGET || record.service !== "neha-computer") return null;
  switch (record.event) {
    case "computer.connected": return "Online";
    case "computer.disconnected": return "Offline";
    case "computer.screen.opened":
    case "computer.screen.closed":
    case "computer.control.changed":
      if (!Number.isSafeInteger(record.viewers) || record.viewers < 0 ||
          typeof record.controlled !== "boolean") return null;
      if (record.controlled) return "Controlled remotely";
      return record.viewers > 0 ? "Being watched remotely" : "Online";
    default: return null;
  }
}

/** Close the owned daemon's stdin so it releases held input and joins viewers.
 * A repeat click or a stalled shutdown kills only this daemon's tree. */
function stopComputerDaemon(child, { force = false, graceMs = 8000, closeMs = 500, log = console.error } = {}) {
  const live = () => child?.pid && child.exitCode === null && child.signalCode === null;
  if (!live()) {
    // A daemon that exited but has not emitted "close" still holds its handle.
    // Wait briefly so the caller can clear it instead of spinning.
    if (!child?.pid) return;
    return new Promise(resolve => {
      const timeout = setTimeout(resolve, closeMs);
      child.once("close", () => {
        clearTimeout(timeout);
        resolve();
      });
    });
  }
  const pid = child.pid;
  const terminate = () => {
    if (!live()) return;
    if (process.platform === "win32") {
      const result = spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true, stdio: "ignore" });
      if (result.status !== 0) log("could not stop the Local Computer tree");
    } else {
      killDaemonGroups(pid, log);
    }
  };
  return new Promise(resolve => {
    const timeout = setTimeout(terminate, graceMs);
    child.once("close", () => { clearTimeout(timeout); resolve(); });
    if (force) terminate();
    else if (!child.stdin.writableEnded) child.stdin.end();
  });
}

module.exports = {
  STATUS_TARGET,
  findPairing,
  localComputerId,
  localComputerStatus,
  machineName,
  migrateLocalPairing,
  pairingWorkspace,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  readPairingsOptional,
  refreshPairingSpaceUrl,
  removePairing,
  spaceKey,
  startRemotePairing,
  stopComputerDaemon,
  upsertPairing,
  workspaceSlug,
  writePairings,
};
