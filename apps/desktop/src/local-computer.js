const fs = require("node:fs");
const { spawnSync } = require("node:child_process");

/** The paired Computer id, only when its pairing belongs to this Local Space. */
function localComputerId(configFile, spaceUrl) {
  if (typeof spaceUrl !== "string" || spaceUrl === "") return null;
  let expected;
  try {
    expected = new URL(spaceUrl).origin;
  } catch {
    return null;
  }
  try {
    const config = JSON.parse(fs.readFileSync(configFile, "utf8"));
    if (typeof config?.computer !== "string" || config.computer.trim() === "") return null;
    if (typeof config.space_url !== "string") return null;
    if (new URL(config.space_url).origin !== expected) return null;
    return config.computer;
  } catch {
    return null;
  }
}

const STATUS_TARGET = "neha::computer::status";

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
function stopComputerDaemon(child, { force = false, graceMs = 8000, log = console.error } = {}) {
  const live = () => child?.pid && child.exitCode === null && child.signalCode === null;
  if (!live()) return;
  const pid = child.pid;
  const terminate = () => {
    if (!live()) return;
    if (process.platform === "win32") {
      const result = spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true, stdio: "ignore" });
      if (result.status !== 0) log("could not stop the Local Computer tree");
    } else {
      try { process.kill(-pid, "SIGKILL"); } catch (error) {
        if (error.code !== "ESRCH") log("could not stop the Local Computer group:", error.message);
      }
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
