const fs = require("node:fs");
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

module.exports = { localComputerId, localComputerStatus, stopComputerDaemon, STATUS_TARGET };
