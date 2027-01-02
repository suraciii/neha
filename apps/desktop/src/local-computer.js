const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { createHash, randomBytes } = require("node:crypto");
const { spawn, spawnSync } = require("node:child_process");
const { cliInvocation } = require("./cli-process");
const { spaceEndpoints } = require("./generated/endpoints");

const PAIRINGS_VERSION = 2;
const PAIRING_COMMAND_TIMEOUT_MS = 15_000;
// The error code of a pairing table that could not be read; a caller may retry.
const UNREADABLE_PAIRINGS = "E_PAIRINGS_UNREADABLE";
const COMPUTER_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const PAIRING_CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const PAIRING_CODE_LENGTH = 8;
const PAIRING_DEVICE_LENGTH = 22;
// The pairing tables already read, by config file and the stamp of its last
// write. The CLI is the only writer, and it replaces the file, so a changed
// stamp is the one sign that the cached answer is stale.
/** @typedef {{ space_key: string, space_url: string, computer: string, workspace: string }} PairingRecord */
/** @typedef {{ pid: number, parent: number, group: number, start: string }} ProcessRow */
/** @typedef {{ version: number, spaces: PairingRecord[] }} PairingTable */
/** @typedef {{ pid?: number, exitCode?: number | null, signalCode?: string | null, stdin?: { writableEnded?: boolean, end?(): void } | null, once(event: string, listener: (...args: any[]) => void): void }} DaemonChild */

/** @type {Map<string, { stamp: string, table: PairingTable }>} */
const pairingTables = new Map();

/** The stable key of a Space URL, or null when the value is not a pure origin.
 *
 * Version 2 stores a Local Space's key without the random port its browser
 * hostname carries, so a restart still finds the same pairing. Every other
 * Space keeps its origin. The rule matches the CLI's `space_key`: a record
 * with userinfo, a path beyond `/`, a query, or a fragment is not a pairing
 * identity and is refused by the Rust reader too.
 * @param {unknown} value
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

/** Whether a URL hostname names this machine's loopback.
 * @param {string} hostname
 */
function isLoopbackHostname(hostname) {
  const host = hostname.replace(/^\[|\]$/g, "");
  return (
    host === "127.0.0.1" || host === "::1" || host === "localhost" || host.endsWith(".localhost")
  );
}

/** Whether a value is the canonical UUIDv7 a Computer id must be.
 * @param {unknown} value
 */
function isComputerId(value) {
  return typeof value === "string" && COMPUTER_ID.test(value);
}

/**
 * @param {unknown} value
 * @returns {value is Record<string, unknown>}
 */
function isPlainObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** The on-disk identity of a path, resolving symlinks when it exists.
 * @param {string} value
 */
function resolvedPath(value) {
  try {
    return fs.realpathSync(value);
  } catch {
    return path.resolve(value);
  }
}

/** Whether one resolved path is the other or sits below it, by path segment.
 * @param {string} parent
 * @param {string} child
 */
function pathContains(parent, child) {
  const relative = path.relative(resolvedPath(parent), resolvedPath(child));
  return (
    relative === "" ||
    (relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative))
  );
}

/** Whether two Workspaces are the same directory or one contains the other.
 * @param {string} left
 * @param {string} right
 */
function pathsOverlap(left, right) {
  return pathContains(left, right) || pathContains(right, left);
}

/**
 * Reads one record of the CLI's `pairings --json` answer.
 *
 * The CLI is the only reader of the pairing table: it checks every record
 * against the full set of rules, refuses the whole file when one is unusable,
 * and keeps tokens out of its answer. So this only checks the shape of the
 * answer; a record that is not four strings is not an answer to trust.
 * @param {unknown} entry
 * @returns {PairingRecord | null}
 */
function pairingRecord(entry) {
  if (!isPlainObject(entry)) return null;
  const { space_key, space_url, computer, workspace } = entry;
  if (
    typeof space_key !== "string" ||
    typeof space_url !== "string" ||
    typeof computer !== "string" ||
    typeof workspace !== "string"
  ) {
    return null;
  }
  return { space_key, space_url, computer, workspace };
}

/**
 * The error a caller may retry: the table could not be read, which is not
 * the same answer as "this machine is paired with no Space".
 *
 * The reason never carries the table's content: a token or a Space address
 * must not reach a log through it.
 * @param {string} configFile
 * @param {string} reason
 */
function unreadablePairings(configFile, reason) {
  const error = /** @type {Error & { code: string }} */ (
    new Error(`the saved Computer configuration at ${configFile} could not be read: ${reason}`)
  );
  error.code = UNREADABLE_PAIRINGS;
  return error;
}

/** The pairing table in one CLI answer, or the error that says there is none.
 * @param {unknown} body
 * @param {string} configFile
 * @returns {PairingTable}
 */
function pairingTable(body, configFile) {
  const source = /** @type {{ version?: unknown, spaces?: unknown } | null | undefined} */ (body);
  if (source?.version !== PAIRINGS_VERSION || !Array.isArray(source.spaces)) {
    throw unreadablePairings(configFile, "the CLI did not answer with a pairing table");
  }
  const spaces = source.spaces.map(pairingRecord);
  if (spaces.some((entry) => entry === null)) {
    throw unreadablePairings(configFile, "the CLI did not answer with a pairing table");
  }
  return { version: PAIRINGS_VERSION, spaces: /** @type {PairingRecord[]} */ (spaces) };
}

/** The stamp of a pairing table's last write; a missing file is one stamp too.
 * @param {string} configFile
 * @returns {string}
 */
function tableStamp(configFile) {
  try {
    const stats = fs.statSync(configFile);
    return `${stats.ino}:${stats.size}:${stats.mtimeMs}`;
  } catch (error) {
    const failure = /** @type {NodeJS.ErrnoException} */ (error);
    if (failure.code === "ENOENT") return "missing";
    throw unreadablePairings(configFile, failure.message);
  }
}

/**
 * The environment one pairing CLI child starts with.
 *
 * Pairing commands only read and write the pairing table; relay settings
 * inherited from the Desktop's environment must never reach them.
 * @param {Record<string, string | undefined>} overrides
 */
function pairingEnv(overrides) {
  const env = { ...process.env, ...overrides };
  delete env.NEHA_RELAY_URL;
  delete env.NEHA_RELAY_TOKEN;
  // The desktop-hosted sign-in channels belong to the Local Space child only.
  delete env.NEHA_DESKTOP_LOCAL_AUTH;
  // A parent Bot shell's run credentials must never redirect pairing commands.
  delete env.NEHA_BOT_TOKEN;
  delete env.NEHA_SPACE_URL;
  delete env.NEHA_CHAT;
  delete env.NEHA_BOT_HOST;
  return env;
}

/** Asks the CLI for the validated pairing table saved at `configFile`.
 * @param {string} binaryPath
 * @param {string} configFile
 * @returns {PairingTable}
 */
function loadPairings(binaryPath, configFile) {
  let result;
  const invocation = cliInvocation(binaryPath, ["computer", "pairings", "--json"]);
  try {
    result = spawnSync(invocation.command, invocation.args, {
      env: pairingEnv({
        NEHA_COMPUTER_HOME: path.dirname(configFile),
        ...invocation.env,
      }),
      encoding: "utf8",
      timeout: PAIRING_COMMAND_TIMEOUT_MS,
      maxBuffer: 1 << 20,
      windowsHide: true,
    });
  } catch (error) {
    throw unreadablePairings(
      configFile,
      /** @type {{ message?: string }} */ (error).message ?? String(error),
    );
  }
  if (result.error) throw unreadablePairings(configFile, result.error.message);
  if (result.status !== 0) {
    throw unreadablePairings(configFile, "the CLI refused the saved table");
  }
  let body;
  try {
    body = JSON.parse(result.stdout);
  } catch {
    throw unreadablePairings(configFile, "the CLI did not answer with JSON");
  }

  return pairingTable(body, configFile);
}

/**
 * Reads the validated pairing table at `configFile` through the CLI.
 *
 * Only the CLI reads the table, so the shell and every `neha computer`
 * command agree on what a pairing is. A machine paired with no Space is an
 * empty table; a table that cannot be read is an error, so no caller
 * mistakes a broken table for an unpaired machine and pairs the Space twice.
 * The answer is kept until the file changes, so asking again while nothing
 * was written starts no process.
 * @param {string} binaryPath
 * @param {string} configFile
 * @returns {PairingTable}
 */
function readPairings(binaryPath, configFile) {
  const stamp = tableStamp(configFile);
  const known = pairingTables.get(configFile);
  if (known && known.stamp === stamp) return known.table;
  const table = loadPairings(binaryPath, configFile);
  pairingTables.set(configFile, { stamp, table });

  return table;
}

/**
 * Reads the table ahead of the first synchronous ask, so a cold binary does
 * not stall a menu. A failure here is only logged: the next read reports it.
 * @param {string} binaryPath
 * @param {string} configFile
 */
async function prefetchPairings(binaryPath, configFile) {
  const stamp = tableStamp(configFile);
  const { body } = await runPairingCommand(binaryPath, path.dirname(configFile), [
    "computer",
    "pairings",
    "--json",
  ]);
  const table = pairingTable(body, configFile);
  pairingTables.set(configFile, { stamp, table });

  return table;
}

/** The record that names the same Space as `spaceUrl`, or null.
 * @param {string} binaryPath
 * @param {string} configFile
 * @param {string} spaceUrl
 */
function findPairing(binaryPath, configFile, spaceUrl) {
  const key = spaceKey(spaceUrl);
  if (key === null) return null;
  return (
    readPairings(binaryPath, configFile).spaces.find((saved) => saved.space_key === key) ?? null
  );
}

/** The paired Computer id, only when a valid pairing belongs to this Space.
 * @param {string} binaryPath
 * @param {string} configFile
 * @param {string} spaceUrl
 */
function localComputerId(binaryPath, configFile, spaceUrl) {
  try {
    return findPairing(binaryPath, configFile, spaceUrl)?.computer ?? null;
  } catch {
    return null;
  }
}

/** Runs the bundled CLI's hidden pairing-table command with a bounded wait.
 * @param {string} binaryPath
 * @param {string} computerHome
 * @param {string[]} args
 * @param {{ input?: string | null, timeoutMs?: number }} [options]
 */
function runPairingCommand(
  binaryPath,
  computerHome,
  args,
  { input = null, timeoutMs = 15_000 } = {},
) {
  return new Promise((resolve, reject) => {
    const invocation = cliInvocation(binaryPath, args);
    let child;
    try {
      child = spawn(invocation.command, invocation.args, {
        env: pairingEnv({ NEHA_COMPUTER_HOME: computerHome, ...invocation.env }),
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
      });
    } catch {
      reject(new Error("the pairing table command could not start"));
      return;
    }
    let stdout = "";
    let stderr = "";
    let settled = false;
    /** @type {ReturnType<typeof setTimeout> | undefined} */
    let timer;
    /** @param {unknown} error @param {unknown} [value] */
    const finish = (error, value) => {
      if (settled) return;
      settled = true;
      if (timer !== undefined) clearTimeout(timer);
      if (error) reject(error);
      else resolve(value);
    };
    timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {}
      finish(new Error("the pairing table command timed out"));
    }, timeoutMs);
    child.stdout.on("data", (chunk) => {
      if (stdout.length < 65_536) stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      if (stderr.length < 65_536) stderr += chunk;
    });
    child.once("error", () => finish(new Error("the pairing table command could not start")));
    child.once("close", (code, signal) => {
      if (code !== 0) {
        finish(new Error(`the pairing table command failed (${code ?? signal})`));
        return;
      }
      let body = null;
      try {
        body = JSON.parse(stdout.trim());
      } catch {}
      finish(null, { body, stderr });
    });
    child.stdin.on("error", () => {});
    child.stdin.end(input ?? "");
  });
}

/** Applies one approved pairing through the CLI's locked writer.
 * @param {string} binaryPath
 * @param {string} computerHome
 * @param {unknown} entry
 */
async function applyPairing(binaryPath, computerHome, entry) {
  const record = pairingRecord(entry);
  const source = /** @type {{ token?: unknown }} */ (entry);
  if (record === null || typeof source?.token !== "string") {
    throw new Error("the pairing is not usable");
  }
  const result = await runPairingCommand(
    binaryPath,
    computerHome,
    [
      "computer",
      "pairings",
      "apply",
      "--operation",
      "upsert",
      "--space",
      record.space_key,
      "--space-url",
      record.space_url,
      "--computer",
      record.computer,
      "--working-dir",
      record.workspace,
    ],
    { input: JSON.stringify({ token: source.token }) },
  );
  if (result.body?.changed !== true) throw new Error("the pairing table refused the update");
  return true;
}

/** Points one saved Local Space record at the origin this start serves.
 * @param {string} binaryPath
 * @param {string} computerHome
 * @param {string} key
 * @param {string} spaceUrl
 */
async function refreshPairing(binaryPath, computerHome, key, spaceUrl) {
  if (spaceKey(spaceUrl) === null) throw new Error("the Space URL is not usable");
  const result = await runPairingCommand(binaryPath, computerHome, [
    "computer",
    "pairings",
    "apply",
    "--operation",
    "refresh",
    "--space",
    key,
    "--space-url",
    spaceUrl,
  ]);
  if (result.body?.changed !== true) throw new Error("the pairing table has no such pairing");
  return true;
}

/**
 * Forgets one Space's pairing through the CLI's locked writer, and says
 * whether a record was removed.
 *
 * With `computer`, only the record naming that Computer goes. A rollback
 * takes back what its own transaction wrote and leaves a record another
 * process put under the same key meanwhile; a missing record is no error.
 */
/**
 * @param {string} binaryPath
 * @param {string} computerHome
 * @param {string} key
 * @param {{ computer?: string }} [options]
 */
async function removePairing(binaryPath, computerHome, key, { computer } = {}) {
  const args = ["computer", "pairings", "apply", "--operation", "remove-if", "--space", key];
  if (computer !== undefined) args.push("--computer", computer);
  const result = await runPairingCommand(binaryPath, computerHome, args);

  return result.body?.changed === true;
}

/** The Workspace a saved pairing already names for this Space, or null.
 * @param {string} binaryPath
 * @param {string} configFile
 * @param {string} spaceUrl
 */
function pairingWorkspace(binaryPath, configFile, spaceUrl) {
  const saved = findPairing(binaryPath, configFile, spaceUrl);
  return typeof saved?.workspace === "string" && saved.workspace !== "" ? saved.workspace : null;
}

/** The first eight bytes of SHA-256 as sixteen lowercase hex digits.
 * @param {unknown} spaceKeyValue
 */
function shortDigest(spaceKeyValue) {
  return createHash("sha256").update(String(spaceKeyValue)).digest("hex").slice(0, 16);
}

/**
 * A stable, readable, filesystem-safe directory name for one Space.
 *
 * A leading `http://` or `https://` is dropped before the readable part is
 * formed, so a Space's own address never leaves its URL scheme in the name;
 * the digest hashes the whole Space key and keeps two Spaces whose readable
 * parts collide in separate directories. It mirrors the CLI's
 * `workspace_slug` so both sides name one Space's default Workspace the same.
 * @param {unknown} spaceKeyValue
 */
function workspaceSlug(spaceKeyValue) {
  const key = String(spaceKeyValue);
  // ASCII-only, as Rust's `eq_ignore_ascii_case`: a look-alike Unicode letter
  // must not make a different key strip its scheme.
  const name = key.replace(/^[Hh][Tt][Tt][Pp][Ss]?:\/\//, "");
  let readable = "";
  let separator = false;
  for (const character of name) {
    if (/[A-Za-z0-9]/.test(character)) {
      if (separator && readable !== "") readable += "-";
      separator = false;
      readable += character.toLowerCase();
    } else {
      separator = true;
    }
  }
  readable = readable.slice(0, 40).replace(/-+$/, "");
  const digest = shortDigest(key);
  return readable === "" ? `space-${digest}` : `${readable}-${digest}`;
}

/** A fresh 32-byte URL-safe secret, in the shape the Space accepts. */
function randomSecret() {
  return randomBytes(32).toString("base64url");
}

const MACHINE_NAME_MAX = 64;
const MACHINE_NAME_FALLBACK = "Computer";
const SCUTIL_PATH = "/usr/sbin/scutil";
const SCUTIL_TIMEOUT_MS = 2_000;

/** A hostname-shaped name: control-free, trimmed, and at most 64 characters.
 * @param {unknown} raw
 * @param {{ stripLocal?: boolean }} [options]
 */
function cleanMachineName(raw, { stripLocal = false } = {}) {
  let text = String(raw ?? "")
    // biome-ignore lint/suspicious/noControlCharactersInRegex: control characters are what this machine-name cleaner strips.
    .replace(/[\u0000-\u001f\u007f-\u009f]/g, "")
    .trim();
  // The mDNS suffix belongs to the lookup, not the machine's name, and is
  // removed before the bound so a long hostname keeps its readable part.
  if (stripLocal) text = text.replace(/\.local\.?$/i, "").trim();
  // Truncate by code point so a surrogate pair is never split, then trim the
  // cut: trailing whitespace at the boundary would otherwise survive.
  return [...text].slice(0, MACHINE_NAME_MAX).join("").trim();
}

/** macOS's human-readable computer name, or "" when scutil cannot answer.
 * @param {typeof spawnSync} run
 */
function scutilComputerName(run) {
  try {
    const result = run(SCUTIL_PATH, ["--get", "ComputerName"], {
      encoding: "utf8",
      timeout: SCUTIL_TIMEOUT_MS,
      windowsHide: true,
    });
    if (!result || result.error || result.status !== 0) return "";
    return String(result.stdout ?? "").trim();
  } catch {
    return "";
  }
}

/**
 * The name this machine reports to a Space, or null when it has no usable name.
 *
 * macOS prefers the human-readable ComputerName scutil knows; everywhere the
 * operating system host name is the fallback, without the `.local` suffix
 * Bonjour appends. This is the User's name for the computer, never a
 * placeholder, so a caller that needs a label falls back itself. Both probes
 * stay silent on failure so pairing and Setup never block on a missing tool.
 * The `runner` and `hostname` hooks exist so the policy can be unit-tested
 * without reading the host's own identity.
 * @param {{ platform?: string, runner?: typeof spawnSync, hostname?: () => string }} [options]
 * @returns {string | null}
 */
function detectedMachineName(options = {}) {
  try {
    const {
      platform = process.platform,
      runner = spawnSync,
      hostname = os.hostname,
    } = options ?? {};
    if (platform === "darwin") {
      const named = cleanMachineName(scutilComputerName(runner));
      if (named !== "") return named;
    }
    let host = "";
    try {
      host = hostname() ?? "";
    } catch {
      host = "";
    }
    const name = cleanMachineName(host, { stripLocal: true });
    return name === "" ? null : name;
  } catch {
    return null;
  }
}

/**
 * The name this machine reports to a Space, bounded and control-free.
 *
 * It is the detected name, or the `"Computer"` placeholder when the platform
 * has no usable name, so a Computer record always has a label.
 * @param {{ platform?: string, runner?: typeof spawnSync, hostname?: () => string }} [options]
 */
function machineName(options) {
  return detectedMachineName(options) ?? MACHINE_NAME_FALLBACK;
}

/**
 * @param {unknown} value
 */
function pairingDevice(value) {
  return (
    typeof value === "string" &&
    value.length === PAIRING_DEVICE_LENGTH &&
    /^[A-Za-z0-9_-]+$/.test(value) &&
    Buffer.from(value, "base64url").length === 16
  );
}

/**
 * @param {unknown} value
 */
function pairingCode(value) {
  return (
    typeof value === "string" &&
    value.length === PAIRING_CODE_LENGTH &&
    [...value].every((character) => PAIRING_CODE_ALPHABET.includes(character))
  );
}

/**
 * @param {Response} response
 * @param {string} spaceUrl
 */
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

/**
 * @param {string} spaceUrl
 * @param {string} path
 */
function pairingUrl(spaceUrl, path) {
  if (spaceKey(spaceUrl) === null) throw new Error("the Space URL is not usable");
  const base = String(spaceUrl).replace(/\/+$/, "");
  return new URL(`${base}${path}`).href;
}

/**
 * Starts a pairing code request for this machine.
 *
 * The machine generates and keeps the token and polling secret; the Space
 * stores their digests and answers with the device and code a signed-in User
 * approves. The request carries no session: a Hosted Space pairs a machine by
 * code, not by a credential the shell happens to hold.
 * @param {string} spaceUrl
 * @param {{ machine: string, workspace: string, token: string, pollSecret: string, fetchImpl?: typeof fetch, signal?: AbortSignal | null }} options
 */
async function startRemotePairing(
  spaceUrl,
  { machine, workspace, token, pollSecret, fetchImpl = fetch, signal },
) {
  const started = await fetchImpl(pairingUrl(spaceUrl, spaceEndpoints.computersPair), {
    method: "POST",
    headers: { accept: "application/json", "content-type": "application/json" },
    body: JSON.stringify({ machine, workspace, token, poll_secret: pollSecret }),
    redirect: "error",
    // A Stop aborts the request at once; the transaction still settles, so a
    // quit never has to wait for the Space's first answer. The deadline still
    // applies: the caller's signal must not disable it.
    signal: signal
      ? AbortSignal.any([signal, AbortSignal.timeout(30_000)])
      : AbortSignal.timeout(30_000),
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
 * forgot the pairing because its code expired or was replaced. The Space's
 * answer is not echoed: only a canonical Computer id is accepted.
 * @param {string} spaceUrl
 * @param {string} device
 * @param {string} pollSecret
 * @param {{ fetchImpl?: typeof fetch }} [options]
 */
async function pollRemotePairing(spaceUrl, device, pollSecret, { fetchImpl = fetch } = {}) {
  const response = await fetchImpl(
    pairingUrl(spaceUrl, spaceEndpoints.computersPairByDevice(device)),
    {
      method: "POST",
      headers: { accept: "application/json", "content-type": "application/json" },
      body: JSON.stringify({ secret: pollSecret }),
      redirect: "error",
      signal: AbortSignal.timeout(30_000),
    },
  );
  if (response.status === 404) return { state: "gone" };
  const body = await pairingResponse(response, spaceUrl);
  if (body?.state === "pending") return { state: "pending" };
  if (body?.state === "approved") {
    if (!isComputerId(body.computer)) {
      throw new Error("the Space answered with an unusable Computer identifier");
    }
    return { state: "approved", computer: body.computer };
  }
  throw new Error("the Space answered an unusable pairing poll");
}

/** The connect-failure reason that means the Space refused the pairing token. */
const CREDENTIAL_REJECTED = "credential";
// Controller statuses for a Local Computer whose daemon is alive but cannot
// work until it or its Space updates. They replace the connection word in the
// menu and tray, and the shell never exposes their protocol details.
const NEEDS_UPDATE_STATUS = "Needs update";
const SPACE_OUTDATED_STATUS = "Space needs update";
const UPDATE_AVAILABLE_STATUS = "Update available";

/** The ancestry of live Unix processes. A driver or shell can start a new
 * session, so a signal to the daemon's group alone does not reach them all.
 * @param {typeof spawnSync} [run]
 * @param {string} [platform]
 * @returns {ProcessRow[]}
 */
function processTable(run = spawnSync, platform = process.platform) {
  if (platform === "linux") {
    /** @type {ProcessRow[]} */
    const rows = [];
    for (const entry of fs.readdirSync("/proc")) {
      if (!/^\d+$/.test(entry)) continue;
      try {
        const stat = fs.readFileSync(`/proc/${entry}/stat`, "utf8");
        // comm is parenthesized and may itself contain spaces and parentheses.
        const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
        rows.push({
          pid: Number(entry),
          parent: Number(fields[1]),
          group: Number(fields[2]),
          start: fields[19],
        });
      } catch {
        /* A process may exit during the scan. */
      }
    }
    return rows;
  }
  const result = run("/bin/ps", ["-axo", "pid=,ppid=,pgid=,lstart="], {
    encoding: "utf8",
    timeout: 1500,
  });
  if (result?.status !== 0) throw new Error("could not inspect the process table");
  const trimmed = String(result.stdout ?? "").trim();
  if (trimmed === "") return [];
  return trimmed.split("\n").map((line) => {
    const [pid, parent, group, ...start] = line.trim().split(/\s+/);
    return {
      pid: Number(pid),
      parent: Number(parent),
      group: Number(group),
      start: start.join(" "),
    };
  });
}

/**
 * @param {number} pid
 * @param {(message: string, detail?: string) => void} log
 * @param {{
 *   kill?: (pid: number, signal?: NodeJS.Signals | number) => unknown,
 *   spawnSync?: typeof spawnSync,
 *   platform?: string,
 *   readProcessTable?: () => ProcessRow[],
 * }} [hooks]
 */
function killDaemonGroups(pid, log, hooks = {}) {
  const killProcess = hooks.kill ?? process.kill;
  const runSpawnSync = hooks.spawnSync ?? spawnSync;
  const platform = hooks.platform ?? process.platform;
  const readProcessTable = hooks.readProcessTable ?? (() => processTable(runSpawnSync, platform));
  /** @param {number} id */
  const kill = (id) => {
    try {
      killProcess(id, "SIGKILL");
    } catch (error) {
      const failure = /** @type {{ code?: string, message?: string }} */ (error);
      if (failure.code !== "ESRCH")
        log("could not stop a Local Computer process:", failure.message);
    }
  };
  try {
    const rows = readProcessTable();
    /** @type {ProcessRow[]} */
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
      const current = new Map(readProcessTable().map((row) => [row.pid, row]));
      for (const row of descendants.reverse()) {
        const now = current.get(row.pid);
        if (now?.start !== row.start || now?.parent !== row.parent) continue;
        if (now.group === row.pid) kill(-row.pid);
        kill(row.pid);
      }
    }
  } catch (error) {
    log(
      "could not inspect Local Computer descendants:",
      /** @type {{ message?: string }} */ (error).message,
    );
  }
  kill(-pid);
  kill(pid);
}

/**
 * Parses one line from the Desktop-managed daemon's stdout control pipe.
 *
 * The daemon writes one NDJSON `DesktopControlEvent` per line only when this
 * shell starts it (`NEHA_DESKTOP_MANAGED=1`); its `tracing` output stays on
 * stderr as diagnostics and is never parsed. Every field the shell acts on is
 * checked here, so a line that does not name a known event with usable fields
 * is not an event.
 *
 * The Desktop shell and its bundled daemon ship in lockstep, so this protocol
 * has no version negotiation: the shell does not fall back to the old stderr
 * tracing records or the old update handoff shape.
 *
 * A `desktop_update` event carries the short-lived `desktop_feed_ticket`; the
 * caller hands its request to the updater and never logs it.
 * @param {string} line
 * @returns {
 *   | { type: "connected" }
 *   | { type: "disconnected" }
 *   | { type: "screen", change: "opened" | "closed" | "control_changed", viewers: number, controlled: boolean }
 *   | { type: "action", phase: "started" | "finished" | "cancelled", bot_id: string, status: string | null }
 *   | { type: "connect_failed", reason: string }
 *   | { type: "update_required", reason: string }
 *   | { type: "update_available" }
 *   | { type: "desktop_update", request: { request_id: string, target_version: string, manifest_path: string, expected_sha256: string | null, space_url: string | null, desktop_feed_ticket: string | null, auto_install: boolean } }
 *   | { type: "desktop_update_ack", request_id: string }
 *   | null
 * }
 */
function parseDesktopControlEvent(line) {
  let record;
  try {
    record = JSON.parse(line);
  } catch {
    return null;
  }
  if (!isPlainObject(record)) return null;
  // Each branch below validates the fields it reads before using them.
  const fields = /** @type {Record<string, any>} */ (record);
  if (typeof fields.event !== "string") return null;
  switch (fields.event) {
    case "connected":
      return { type: "connected" };
    case "disconnected":
      return { type: "disconnected" };
    case "screen": {
      if (
        fields.change !== "opened" &&
        fields.change !== "closed" &&
        fields.change !== "control_changed"
      ) {
        return null;
      }
      if (!Number.isSafeInteger(fields.viewers) || fields.viewers < 0) return null;
      if (typeof fields.controlled !== "boolean") return null;
      return {
        type: "screen",
        change: fields.change,
        viewers: fields.viewers,
        controlled: fields.controlled,
      };
    }
    case "action": {
      if (
        fields.phase !== "started" &&
        fields.phase !== "finished" &&
        fields.phase !== "cancelled"
      ) {
        return null;
      }
      if (typeof fields.bot_id !== "string" || fields.bot_id === "") return null;
      if (
        fields.status !== undefined &&
        fields.status !== null &&
        typeof fields.status !== "string"
      ) {
        return null;
      }
      return {
        type: "action",
        phase: fields.phase,
        bot_id: fields.bot_id,
        status: fields.status ?? null,
      };
    }
    case "connect_failed":
      if (typeof fields.reason !== "string" || fields.reason === "") return null;
      return { type: "connect_failed", reason: fields.reason };
    case "update_required":
      if (typeof fields.reason !== "string" || fields.reason === "") return null;
      return { type: "update_required", reason: fields.reason };
    case "update_available":
      return { type: "update_available" };
    case "desktop_update": {
      const request = desktopUpdateRequest(fields);
      return request === null ? null : { type: "desktop_update", request };
    }
    case "desktop_update_ack":
      if (typeof fields.request_id !== "string" || fields.request_id === "") return null;
      return { type: "desktop_update_ack", request_id: fields.request_id };
    default:
      return null;
  }
}

/**
 * The update request a `desktop_update` control event hands to the shell.
 *
 * A Desktop-managed daemon never replaces its bundled Computer itself. When
 * the Space asks it to update, it writes one `desktop_update` event and the
 * shell downloads the app update instead. The event names the request, the
 * Space that asked (so the shell can address the proxy feed), and the
 * short-lived ticket the Space issued for that download. That ticket is the
 * only credential here and is limited to this request's short-lived feed
 * downloads from that Space; the Computer's own token never travels on this
 * pipe.
 *
 * The shape is checked field by field: a record without a usable request id,
 * target version, or same-origin manifest path is not an answer to trust, and
 * the ticket is read only as a non-empty string.
 * @param {Record<string, unknown>} record
 * @returns {{ request_id: string, target_version: string, manifest_path: string, expected_sha256: string | null, space_url: string | null, desktop_feed_ticket: string | null, auto_install: boolean } | null}
 */
function desktopUpdateRequest(record) {
  const { request_id, target_version, manifest_path } = record;
  if (typeof request_id !== "string" || request_id === "") return null;
  if (typeof target_version !== "string" || target_version === "") return null;
  // The manifest path is the Space's own relative path; an absolute URL or a
  // protocol-relative path would send the shell somewhere else.
  if (
    typeof manifest_path !== "string" ||
    !manifest_path.startsWith("/") ||
    manifest_path.startsWith("//") ||
    manifest_path.includes("://")
  ) {
    return null;
  }
  /** @param {unknown} value */
  const text = (value) => (typeof value === "string" && value !== "" ? value : null);
  return {
    request_id,
    target_version,
    manifest_path,
    expected_sha256: text(record.expected_sha256),
    space_url: text(record.space_url),
    desktop_feed_ticket: text(record.desktop_feed_ticket),
    auto_install: record.auto_install === true,
  };
}

/**
 * Writes one `desktop_update_progress` NDJSON record to the originating
 * daemon's stdin control pipe.
 *
 * The shell reports only the request id, stage, and optional progress detail:
 * the feed ticket stays on the request it arrived with and never returns over
 * this pipe. A closed or destroyed stdin, or a failed write, is not fatal to
 * the update transaction; it is logged and the caller carries on.
 * @param {{ stdin?: { writable?: boolean, destroyed?: boolean, write?: (chunk: string) => unknown } | null } | null | undefined} child
 * @param {string} requestId
 * @param {{ stage?: unknown, progress_pct?: unknown, message?: unknown }} update
 * @param {(message: string, detail?: unknown) => void} [log]
 * @returns {boolean}
 */
function sendDesktopUpdateProgress(child, requestId, update, log = () => {}) {
  const stdin = child?.stdin;
  if (!stdin?.writable || stdin.destroyed || typeof stdin.write !== "function") {
    return false;
  }
  if (typeof requestId !== "string" || requestId === "") return false;
  const stage = typeof update?.stage === "string" && update.stage !== "" ? update.stage : null;
  if (stage === null) return false;
  const rawPercent = update?.progress_pct;
  const progressPct =
    typeof rawPercent === "number" && Number.isFinite(rawPercent)
      ? Math.max(0, Math.min(100, Math.round(rawPercent)))
      : null;
  const message =
    typeof update?.message === "string" && update.message !== "" ? update.message : null;
  try {
    stdin.write(
      `${JSON.stringify({
        event: "desktop_update_progress",
        request_id: requestId,
        stage,
        progress_pct: progressPct,
        message,
      })}\n`,
    );
    return true;
  } catch (error) {
    log(
      "could not send Desktop update progress:",
      /** @type {{ message?: unknown }} */ (error)?.message ?? String(error),
    );
    return false;
  }
}

/**
 * Writes one generic NDJSON control event to a daemon's stdin control pipe.
 *
 * The shell uses this for session and power facts the daemon turns into fresh
 * Space observations. A closed, destroyed, or unwritable pipe is skipped
 * silently: the daemon may be exiting or reconnecting, and losing one notice
 * must never fail the caller.
 * @param {{ stdin?: { writable?: boolean, destroyed?: boolean, write?: (chunk: string) => unknown } | null } | null | undefined} child
 * @param {Record<string, unknown>} event
 * @param {(message: string, detail?: unknown) => void} [log]
 * @returns {boolean}
 */
function sendDesktopInboundEvent(child, event, log = () => {}) {
  const stdin = child?.stdin;
  if (!stdin?.writable || stdin.destroyed || typeof stdin.write !== "function") {
    return false;
  }
  if (!event || typeof event !== "object" || typeof event.event !== "string") return false;
  try {
    stdin.write(`${JSON.stringify(event)}\n`);
    return true;
  } catch (error) {
    log(
      "could not send a Desktop control event:",
      /** @type {{ message?: unknown }} */ (error)?.message ?? String(error),
    );
    return false;
  }
}

/**
 * The controller status one control event reports, or null when the event
 * does not change the connection status.
 * @param {NonNullable<ReturnType<typeof parseDesktopControlEvent>>} event
 * @returns {string | null}
 */
function desktopControlStatus(event) {
  switch (event.type) {
    case "connected":
      return "Online";
    case "disconnected":
      return "Offline";
    case "screen":
      if (event.controlled) return "Controlled remotely";
      return event.viewers > 0 ? "Being watched remotely" : "Online";
    case "update_required":
      return event.reason === "space_outdated" ? SPACE_OUTDATED_STATUS : NEEDS_UPDATE_STATUS;
    case "update_available":
      return UPDATE_AVAILABLE_STATUS;
    case "connect_failed":
      if (event.reason === "version_mismatch") return NEEDS_UPDATE_STATUS;
      if (event.reason === "space_outdated") return SPACE_OUTDATED_STATUS;
      return null;
    default:
      return null;
  }
}

/**
 * A `desktop_feed_ticket` key and its value in text that is not valid JSON
 * (truncated, prefixed, or a text log line). The value may be a JSON-quoted
 * string (possibly escaped or truncated), a bare token, or a structured value
 * that is redacted to the end of the line.
 */
const FEED_TICKET_TEXT =
  /((?:\\?["'])?desktop_feed_ticket(?:\\?["'])?\s*[:=]\s*)(?:\\?"(?:[^"\\]|\\.)*\\?"?|\\?'(?:[^'\\]|\\.)*\\?'?|[[{][^\n]*|(?:[^\s,;&}\]]|\\.)+)/gi;

/**
 * Redacts a feed ticket from raw text that is not valid JSON.
 * @param {string} line
 * @returns {string}
 */
function redactFeedTicketText(line) {
  return line.replace(FEED_TICKET_TEXT, (_match, prefix) => `${prefix}"[redacted]"`);
}

/**
 * Removes a Desktop feed ticket before any daemon output reaches a log.
 *
 * The ticket itself travels only on the daemon's private stdout control pipe;
 * this is defense in depth for a malformed, truncated, or prefixed record on
 * either stream. A valid record is rewritten through JSON; every line is also
 * scrubbed as text so a ticket that is not valid JSON never reaches a log.
 * @param {string} line
 * @returns {string}
 */
function redactLocalComputerLogLine(line) {
  let text = line;
  try {
    const record = JSON.parse(line);
    if (isPlainObject(record) && Object.hasOwn(record, "desktop_feed_ticket")) {
      record.desktop_feed_ticket = "[redacted]";
      text = JSON.stringify(record);
    }
  } catch {}
  return redactFeedTicketText(text);
}

/** Close the owned daemon's stdin so it releases held input and joins viewers.
 * A repeat click or a stalled shutdown kills only this daemon's tree.
 * @param {DaemonChild | null | undefined} child
 * @param {{
 *   force?: boolean,
 *   graceMs?: number,
 *   closeMs?: number,
 *   log?: (message: string, detail?: string) => void,
 *   kill?: (pid: number, signal?: NodeJS.Signals | number) => unknown,
 *   spawnSync?: typeof spawnSync,
 *   platform?: string,
 *   readProcessTable?: () => ProcessRow[],
 * }} [options]
 */
function stopComputerDaemon(
  child,
  {
    force = false,
    graceMs = 8000,
    closeMs = 500,
    log = console.error,
    kill = process.kill,
    spawnSync: runSpawnSync = spawnSync,
    platform = process.platform,
    readProcessTable,
  } = {},
) {
  const live = () => Boolean(child?.pid && child.exitCode === null && child.signalCode === null);
  if (!live()) {
    // A daemon that exited but has not emitted "close" still holds its handle.
    // Wait briefly so the caller can clear it instead of spinning.
    if (!child?.pid) return;
    const exiting = child;
    return /** @type {Promise<void>} */ (
      new Promise((resolve) => {
        const timeout = setTimeout(() => resolve(undefined), closeMs);
        exiting.once("close", () => {
          clearTimeout(timeout);
          resolve();
        });
      })
    );
  }
  const running = child;
  if (!running?.pid) return;
  const pid = running.pid;
  const terminate = () => {
    if (!live()) return;
    if (platform === "win32") {
      const result = runSpawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], {
        windowsHide: true,
        stdio: "ignore",
      });
      if (result?.status !== 0) log("could not stop the Local Computer tree");
    } else {
      killDaemonGroups(pid, log, { kill, spawnSync: runSpawnSync, platform, readProcessTable });
    }
  };
  return /** @type {Promise<void>} */ (
    new Promise((resolve) => {
      const timeout = setTimeout(terminate, graceMs);
      running.once("close", () => {
        clearTimeout(timeout);
        resolve();
      });
      if (force) terminate();
      else {
        const stdin = /** @type {{ writableEnded?: boolean, end(): void }} */ (running.stdin);
        if (!stdin.writableEnded) stdin.end();
      }
    })
  );
}

module.exports = {
  CREDENTIAL_REJECTED,
  applyPairing,
  desktopControlStatus,
  detectedMachineName,
  findPairing,
  localComputerId,
  NEEDS_UPDATE_STATUS,
  parseDesktopControlEvent,
  SPACE_OUTDATED_STATUS,
  UPDATE_AVAILABLE_STATUS,
  machineName,
  prefetchPairings,
  pairingWorkspace,
  pathsOverlap,
  pollRemotePairing,
  randomSecret,
  readPairings,
  redactLocalComputerLogLine,
  refreshPairing,
  removePairing,
  sendDesktopInboundEvent,
  sendDesktopUpdateProgress,
  shortDigest,
  spaceKey,
  startRemotePairing,
  stopComputerDaemon,
  UNREADABLE_PAIRINGS,
  workspaceSlug,
};
