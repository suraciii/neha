// Pure startup helpers for the desktop shell. The Electron entry point imports
// these; unit tests can require this file without starting Electron.

/** The exit status the CLI returns when a Space's saved store refuses to open. */
const SPACE_DATA_REFUSED = 3;
const STARTUP_ERROR_PREFIX = "NEHA_STARTUP_ERROR ";

/**
 * Reads one line of the Space's startup output.
 *
 * The CLI prints the loopback address first and, on a fresh Space, a
 * Setup line and a browser URL. Keeping this parser separate makes the
 * line protocol testable without spawning a Space.
 *
 * @param {string} line
 * @returns {{ listening?: string, setup?: string, browser?: string, relay?: "connected" | "disconnected" | "auth_failed", relayOrigin?: string, direct?: "ready", directSlug?: string, directRelay?: "connected" | "disconnected" | "auth_failed" } | null}
 */
function parseStartupLine(line) {
  // The whole line must be one relay status: a log line that merely mentions
  // the phrase must never move the shell's relay state.
  const relay = line.match(
    /^Relay status: (connected|disconnected|auth_failed)(?:[ \t]+(\S+))?[ \t]*$/,
  );
  if (relay) {
    if (relay[1] === "connected") {
      return relay[2] ? { relay: "connected", relayOrigin: relay[2] } : null;
    }
    // Only the connected line names an origin; a trailing token on another
    // status is not a status line the CLI prints.
    if (relay[2]) return null;
    return { relay: /** @type {"disconnected" | "auth_failed"} */ (relay[1]) };
  }

  // `neha serve --direct` reports when its P2P endpoint is reachable. The
  // slug is public (it names the peer origin), never a secret.
  const direct = line.match(/^Direct access: ready ([a-z0-9]+)[ \t]*$/);
  if (direct) return { direct: "ready", directSlug: direct[1] };

  // Optional state line a direct relay may print; only a whole line counts.
  const directRelay = line.match(
    /^Direct relay status: (connected|disconnected|auth_failed)[ \t]*$/,
  );
  if (directRelay) {
    return {
      directRelay: /** @type {"connected" | "disconnected" | "auth_failed"} */ (directRelay[1]),
    };
  }

  const listening = line.match(/Neha is listening on (http:\/\/\S+)/);
  if (listening) return { listening: listening[1] };

  const setup = line.match(/Setup: (http:\/\/\S+)/);
  if (setup) return { setup: setup[1] };

  // A Dual-Origin Local Space (Remote Access on) prints the browser host it
  // keeps for this computer instead of the single-origin browser line.
  const localBrowser = line.match(/Local browser: (http:\/\/\S+)/);
  if (localBrowser) return { browser: localBrowser[1] };

  const browser = line.match(/Open in a browser: (http:\/\/\S+)/);
  if (browser) return { browser: browser[1] };

  return null;
}

/**
 * Reads the CLI's one-line machine diagnostic for a refused store.
 *
 * The line is exactly `NEHA_STARTUP_ERROR <compact JSON>` at the start of one
 * stderr line; other tracing lines may surround it. A malformed line, another
 * error code, or a missing Space id is not a refusal.
 *
 * @param {unknown} line
 * @returns {{ code: "space_store_refused", spaceId: string, reason: string } | null}
 */
function parseStartupErrorLine(line) {
  if (typeof line !== "string" || !line.startsWith(STARTUP_ERROR_PREFIX)) return null;
  let payload;
  try {
    payload = JSON.parse(line.slice(STARTUP_ERROR_PREFIX.length).trim());
  } catch {
    return null;
  }
  if (payload === null || typeof payload !== "object" || Array.isArray(payload)) return null;
  if (payload.code !== "space_store_refused") return null;
  if (typeof payload.space_id !== "string" || payload.space_id.trim() === "") return null;
  return {
    code: "space_store_refused",
    spaceId: payload.space_id,
    reason: typeof payload.reason === "string" ? payload.reason : "",
  };
}

/**
 * Whether a finished Local Space start is the CLI's structured store refusal.
 *
 * The exit status and the diagnostic line must agree: exit 3 alone or a stray
 * log line with the prefix is an ordinary start failure.
 *
 * @param {unknown} stderr
 * @param {number | null | undefined} exitCode
 * @returns {{ spaceRefused: true, spaceId: string, reason: string } | null}
 */
function parseStartupRefusal(stderr, exitCode) {
  if (exitCode !== SPACE_DATA_REFUSED) return null;
  for (const line of String(stderr ?? "").split(/\r?\n/)) {
    const parsed = parseStartupErrorLine(line);
    if (parsed !== null) {
      return { spaceRefused: true, spaceId: parsed.spaceId, reason: parsed.reason };
    }
  }
  return null;
}

/** Prefers the one-time Setup URL over a plain browser origin. */
/**
 * @param {{ setup?: string, browser?: string }} started
 * @param {string} origin
 */
function startupUrl(started, origin) {
  return started.setup || started.browser || `${origin}/`;
}

module.exports = {
  SPACE_DATA_REFUSED,
  parseStartupErrorLine,
  parseStartupLine,
  parseStartupRefusal,
  startupUrl,
};
