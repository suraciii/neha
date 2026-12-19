// The desktop shell's local log file.
//
// A log is written for this machine only: nothing is uploaded, and the file
// can contain local paths and the Space's diagnostic lines. Users are told to
// review it before sharing. Startup stdout is not copied here because it can
// carry an invitation secret; only stderr and the shell's own events are.
const fs = require("node:fs");
const path = require("node:path");

/// The name of the log in Electron's per-user logs directory.
const LOG_FILE = "neha-desktop.log";
/// The size at which Electron rotates the file to `neha-desktop.old.log`.
const MAX_BYTES = 5 * 1024 * 1024;

/** @param {{ getPath(name: string): string }} app */
function logFile(app) {
  return path.join(app.getPath("logs"), LOG_FILE);
}

/// Wires electron-log to the platform logs directory and catches crashes.
/** @param {{ getPath(name: string): string }} app */
function configure(app) {
  const log = require("electron-log");
  log.transports.file.resolvePathFn = () => logFile(app);
  log.transports.file.maxSize = MAX_BYTES;
  log.transports.file.level = "info";
  log.transports.console.level = "info";
  log.errorHandler.startCatching({ showDialog: false });
  return log;
}

/// Returns an address that is safe to log: an origin, never a query or hash.
/** @param {unknown} value */
function redactUrl(value) {
  try {
    const url = new URL(String(value));
    return url.protocol === "neha:" ? "a local page" : url.origin;
  } catch {
    return "an unknown address";
  }
}

/// Removes an invitation secret from text before it is logged or shown.
/** @param {unknown} value */
function redactText(value) {
  return String(value).replace(/(invite#)[A-Za-z0-9_-]+/g, "$1<redacted>");
}

/// Returns the last `lines` non-empty lines of a log's text.
/**
 * @param {string} text
 * @param {number} lines
 */
function tailText(text, lines) {
  return text
    .split(/\r?\n/)
    .filter((line) => line.trim() !== "")
    .slice(-lines)
    .join("\n");
}

/// Returns the tail of this machine's log, or an empty string.
/**
 * @param {{ getPath(name: string): string }} app
 * @param {number} [lines]
 */
function tail(app, lines = 20) {
  try {
    return tailText(fs.readFileSync(logFile(app), "utf8"), lines);
  } catch {
    return "";
  }
}

module.exports = {
  LOG_FILE,
  MAX_BYTES,
  configure,
  logFile,
  redactText,
  redactUrl,
  tail,
  tailText,
};
