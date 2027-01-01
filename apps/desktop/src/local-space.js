// The bundled Local Space.
//
// Starting, stopping, and recovering the Space child, plus the paths and
// environment it needs. A caller reaches this domain through the shared ctx.

const defaultFs = require("node:fs");
const defaultOs = require("node:os");
const defaultPath = require("node:path");
const selection = require("./selection");
const { messages: desktopMessages } = require("./i18n");
const { startPagePreviews } = require("./page-preview");
const { hostEndpoints, spaceEndpoints } = require("./generated/endpoints");

/** @typedef {import("node:child_process").ChildProcess} SpaceChild */
/** @typedef {{ name: string, value: string, secure?: boolean, maxAge?: number | null, [key: string]: any }} SessionCookie */
/** @typedef {{ status?: number, headers?: any }} SpaceResponse */

/** How much of the child's stderr a start keeps to recognize a bind refusal. */
const STDERR_LIMIT = 16_384;
/**
 * What each platform prints for a taken TCP port. Other bind failures
 * (permission denied, unavailable address) are not collisions, and the shell
 * must not claim the port is in use for them.
 */
const PORT_CONFLICT_PATTERN =
  /EADDRINUSE|address already in use|only one usage of each socket address|WSAEADDRINUSE|os error 98|\b10048\b/i;

/**
 * The mode one saved Remote Access record launches with.
 *
 * Records from shells or files before relay mode existed kept Remote Access
 * on through the proxy, so an enabled record without a mode is a proxy start.
 *
 * @param {{ enabled?: boolean, mode?: string } | undefined} remoteAccess
 * @returns {"relay" | "proxy"}
 */
function remoteAccessMode(remoteAccess) {
  if (remoteAccess?.mode === "relay" || remoteAccess?.mode === "proxy") {
    return remoteAccess.mode;
  }
  return remoteAccess?.enabled === true ? "proxy" : "relay";
}

/**
 * The command and environment one Local Space start needs.
 *
 * Proxy Remote Access pins the port the proxy fronts and names the canonical
 * HTTPS origin and the proxies the Space may trust. Relay Remote Access keeps
 * the random loopback port, names the relay origin, and passes only the file
 * holding the invite token; its environment stays empty. Without Remote
 * Access the Space keeps its random loopback port and receives no relay flags
 * or variables. Never returns a random port while proxy Remote Access is on:
 * a taken port is a failure to report, not a reason to move.
 *
 * Direct access is a Local Space's own default capability, independent of
 * Remote Access: every launch passes `--direct` unless the saved record turns
 * it off, and a saved direct relay origin adds `--direct-relay`, with the
 * fingerprint that pins that relay's certificate as `--direct-ca-sha256`.
 * Both are public addresses, never secrets, so they ride the command line;
 * no token does.
 *
 * @param {{ enabled?: boolean, mode?: string, relayUrl?: string, externalOrigin?: string, port?: number, trustedProxies?: string, direct?: boolean, directRelayUrl?: string, directCaSha256?: string } | undefined} remoteAccess
 * @param {string} uiDir
 * @param {string} [relayTokenFile]
 * @returns {{ args: string[], env: Record<string, string> }}
 */
function spaceLaunch(remoteAccess, uiDir, relayTokenFile) {
  /** @type {string[]} */
  const directArgs = [];
  if (remoteAccess?.direct !== false) {
    directArgs.push("--direct");
    const directRelay = remoteAccess?.directRelayUrl;
    if (typeof directRelay === "string" && directRelay.trim() !== "") {
      directArgs.push("--direct-relay", selection.normalizeDirectRelayUrl(directRelay));
      // A fingerprint only names the relay it was saved for, so it is passed
      // inside the same branch and dropped when the relay address is empty.
      const directCa = remoteAccess?.directCaSha256;
      if (typeof directCa === "string" && directCa.trim() !== "") {
        directArgs.push("--direct-ca-sha256", selection.normalizeDirectCaSha256(directCa));
      }
    }
  }
  if (remoteAccess?.enabled !== true) {
    return { args: ["serve", "--port", "0", "--ui", uiDir, ...directArgs], env: {} };
  }
  if (remoteAccessMode(remoteAccess) === "relay") {
    const relayUrl = selection.normalizeRelayUrl(remoteAccess.relayUrl);
    if (typeof relayTokenFile !== "string" || relayTokenFile.trim() === "") {
      throw new Error("Relay Remote Access needs a relay token file");
    }
    return {
      args: [
        "serve",
        "--port",
        "0",
        "--ui",
        uiDir,
        "--relay",
        relayUrl,
        "--relay-token-file",
        relayTokenFile,
        ...directArgs,
      ],
      env: {},
    };
  }
  const port = remoteAccess.port;
  if (typeof port !== "number" || !Number.isInteger(port) || port < 1024 || port > 65535) {
    throw new Error("Remote Access needs a port between 1024 and 65535");
  }
  const origin = selection.normalizeExternalOrigin(remoteAccess.externalOrigin);
  return {
    args: ["serve", "--port", String(port), "--ui", uiDir, ...directArgs],
    env: {
      NEHA_PUBLIC_URL: origin,
      NEHA_TRUSTED_PROXIES: String(remoteAccess.trustedProxies ?? ""),
    },
  };
}

/**
 * Whether the Space's stderr (or the error code that ended it) says the
 * configured port is already in use. A test keeps this reusable without
 * spawning anything.
 *
 * @param {unknown} stderr
 * @param {unknown} code
 * @returns {boolean}
 */
function portConflict(stderr, code) {
  if (typeof code === "string" && /EADDRINUSE/i.test(code)) return true;
  return PORT_CONFLICT_PATTERN.test(String(stderr ?? ""));
}

/** How long the desktop waits for the Local Space's account and session exchanges. */
const DESKTOP_AUTH_TIMEOUT_MS = 10_000;
/** The longest OS-derived Username or display name the desktop sends. */
const OWNER_NAME_MAX = 64;

/**
 * Collapses control characters and whitespace into single spaces and bounds
 * the length of one OS-derived identity field.
 *
 * @param {unknown} value
 * @returns {string}
 */
function printableOwnerText(value) {
  if (typeof value !== "string") return "";
  const collapsed = value.replace(/[\p{C}\s]+/gu, " ").trim();
  return Array.from(collapsed).slice(0, OWNER_NAME_MAX).join("").trim();
}

/**
 * The local owner's Username and display name derived from the OS identity.
 *
 * A shell account name becomes the Neha Username after control characters and
 * whitespace are cleaned and the 64-character cap applies; an OS full name,
 * when the platform offers one, becomes the display name. Nothing usable
 * falls back to `owner`.
 *
 * @param {{ username?: unknown, fullName?: unknown, displayName?: unknown, gecos?: unknown } | null | undefined} userInfo
 * @returns {{ username: string, displayName: string }}
 */
function desktopOwnerIdentity(userInfo) {
  const info = userInfo && typeof userInfo === "object" ? userInfo : {};
  const username = printableOwnerText(info.username) || "owner";
  const fullName = [
    info.fullName,
    info.displayName,
    typeof info.gecos === "string" ? info.gecos.split(",")[0] : "",
  ].find((value) => printableOwnerText(value) !== "");
  return {
    username,
    displayName: printableOwnerText(fullName) || username,
  };
}

/**
 * The one-time Setup token from a Setup link's fragment, URL-decoded.
 *
 * @param {unknown} setupUrl
 * @returns {string | null}
 */
function setupTokenFromUrl(setupUrl) {
  if (typeof setupUrl !== "string" || setupUrl.trim() === "") return null;
  let url;
  try {
    url = new URL(setupUrl);
  } catch {
    return null;
  }
  if (url.pathname !== "/setup") return null;
  const fragment = url.hash.startsWith("#") ? url.hash.slice(1) : url.hash;
  if (fragment === "") return null;
  let token;
  try {
    token = decodeURIComponent(fragment);
  } catch {
    return null;
  }
  token = token.trim();
  return token === "" ? null : token;
}

/**
 * Hides a Setup link's one-time fragment token before a child line is echoed.
 *
 * The CLI prints `Setup: <origin>/setup#<token>`; the fragment is the
 * credential, so the echoed line names the link without its secret.
 *
 * @param {unknown} line
 * @returns {string}
 */
function redactSetupLine(line) {
  const text = String(line ?? "");
  return text.replace(/(Setup: https?:\/\/[^\s#]+)#\S*/g, "$1#<redacted>");
}

/**
 * Reads one Set-Cookie header into its cookie and attributes.
 *
 * @param {unknown} header
 * @returns {{ name: string, value: string, maxAge: number | null, secure: boolean, httpOnly: boolean, sameSite: string | null } | null}
 */
function parseSessionCookie(header) {
  if (typeof header !== "string") return null;
  const parts = header.split(";");
  const pair = parts[0] ?? "";
  const separator = pair.indexOf("=");
  if (separator <= 0) return null;
  const name = pair.slice(0, separator).trim();
  const value = pair.slice(separator + 1).trim();
  if (name === "" || value === "") return null;
  const cookie = {
    name,
    value,
    maxAge: /** @type {number | null} */ (null),
    secure: false,
    httpOnly: false,
    sameSite: /** @type {string | null} */ (null),
  };
  for (const raw of parts.slice(1)) {
    const attribute = raw.trim();
    if (attribute === "") continue;
    const index = attribute.indexOf("=");
    const key = (index === -1 ? attribute : attribute.slice(0, index)).trim().toLowerCase();
    const val = index === -1 ? "" : attribute.slice(index + 1).trim();
    if (key === "max-age") {
      const seconds = Number.parseInt(val, 10);
      if (Number.isFinite(seconds)) cookie.maxAge = seconds;
    } else if (key === "secure") {
      cookie.secure = true;
    } else if (key === "httponly") {
      cookie.httpOnly = true;
    } else if (key === "samesite") {
      const mode = val.toLowerCase();
      if (mode === "strict" || mode === "lax" || mode === "none") cookie.sameSite = mode;
    }
  }
  return cookie;
}

/**
 * Builds the login-shell PATH a desktop-launched daemon inherits on Unix.
 * @param {string | undefined} [current]
 * @param {{
 *   platform?: string,
 *   home?: string,
 *   readdirSync?: (dir: string) => string[],
 *   join?: (...parts: string[]) => string,
 * }} [options]
 */
function desktopPath(
  current = process.env.PATH,
  {
    platform = process.platform,
    home = process.env.HOME || defaultOs.homedir(),
    readdirSync = (dir) => defaultFs.readdirSync(dir),
    join = defaultPath.join,
  } = {},
) {
  const candidates = [];
  if (platform === "darwin") {
    candidates.push("/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin");
  } else {
    candidates.push("/usr/local/bin");
  }
  if (home) {
    for (const relative of [".local/bin", ".cargo/bin", ".volta/bin", ".bun/bin", ".deno/bin"]) {
      candidates.push(join(home, relative));
    }
    try {
      const versions = join(home, ".nvm", "versions", "node");
      for (const version of readdirSync(versions).sort().reverse()) {
        candidates.push(join(versions, version, "bin"));
      }
    } catch {}
  }
  const parts = String(current || "")
    .split(":")
    .filter(Boolean);
  for (const directory of candidates) {
    if (directory && !parts.includes(directory)) parts.push(directory);
  }
  return parts.join(":");
}

/** The pathname of one request URL, or null when it cannot be parsed.
 * @param {unknown} url
 */
function requestPathname(url) {
  try {
    return new URL(String(url)).pathname;
  } catch {
    return null;
  }
}

/**
 * Whether one response sets a live Host Session cookie.
 *
 * A sign-in that still needs a second factor answers 2xx without a Host
 * Session, so the response headers, not the route alone, prove the session
 * exists.
 * @param {unknown} responseHeaders
 */
function responseSetsHostSession(responseHeaders) {
  if (!responseHeaders || typeof responseHeaders !== "object") return false;
  for (const [name, raw] of Object.entries(
    /** @type {Record<string, unknown>} */ (responseHeaders),
  )) {
    if (name.toLowerCase() !== "set-cookie") continue;
    const values = Array.isArray(raw) ? raw : [raw];
    for (const value of values) {
      if (typeof value !== "string") continue;
      for (const header of value.split(/,\s*(?=[^;,\s=]+=)/)) {
        const cookie = parseSessionCookie(header);
        if (cookie !== null && selection.isHostCookie(cookie.name)) return true;
      }
    }
  }
  return false;
}

/**
 * The shared shell every domain module reads and writes: configuration, live
 * state, and the functions the modules call by name. The composition root
 * assembles it from this file and the module exports.
 * @typedef {import("./shell-context").ShellContext} ShellContext
 */

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createLocalSpace({ ctx, electron, lib }) {
  const {
    URL,
    clearTimeout,
    cliInvocation,
    Date: DateImpl,
    fetch,
    fs,
    os,
    parseStartupLine,
    parseStartupRefusal,
    path,
    process,
    readline,
    selection,
    setTimeout,
    spawn,
    spawnSync,
    startupUrl,
  } = lib;
  const { session } = electron;
  /** The one Local Space start in flight, shared by every caller. */
  /** @type {Promise<any> | null} */
  let startTask = null;
  /** The Remote Access restart barrier; starts and stops run one at a time. */
  /** @type {Promise<any> | null} */
  let restartTask = null;
  /** The restart a caller is waiting for, cleared when it settles. */
  /** @type {Promise<any> | null} */
  let pendingRestart = null;
  /** Whether the one local 401 recovery hook is registered on this session. */
  let sessionRecoveryInstalled = false;
  /** Origins whose one guarded 401 recovery already ran for the current child. */
  const unauthorizedRecoveryAttempts = new Set();
  /** Origins where the User deliberately signed out during this child. */
  const explicitlySignedOutOrigins = new Set();
  /** In-flight Local Session ensure calls, one promise per origin. */
  /** @type {Map<string, Promise<boolean>>} */
  const pendingSessionEnsures = new Map();
  /** In-flight one-use ticket exchanges, one promise per origin. */
  /** @type {Map<string, Promise<boolean>>} */
  const pendingTicketExchanges = new Map();
  /** The Page preview poller for the running Local Space origin. */
  /** @type {{ stop(): void } | null} */
  let pagePreviews = null;
  /** Whether the Local Space child was stopped; a stale address must not revive polling. */
  let localSpaceStopped = false;
  /** The Local Space stop in flight, so a later caller can adjust its deadline. */
  /** @type {{ task: Promise<void> | null, timeoutMs: number, deadline: number, arm?: (remainingMs: number) => void } | null} */
  let activeStop = null;

  /** Whether a start or restart is still in flight. */
  function localSpaceTransitionsPending() {
    return startTask !== null || pendingRestart !== null;
  }

  /**
   * Waits for every in-flight Local Space start and restart to settle.
   *
   * Cleanup uses this before it stops anything: a restart that is between its
   * stop and start could otherwise spawn a child after cleanup already looked.
   * The loop covers a transition queued by one that was running when the wait
   * began.
   */
  async function waitForLocalSpaceTransitions() {
    for (;;) {
      const pending = [startTask, pendingRestart].filter((task) => task !== null);
      if (pending.length === 0) return;
      await Promise.all(pending.map((task) => task.catch(() => {})));
    }
  }

  /** Stops the Local Space Page preview poller, if one runs. */
  function stopPagePreviews() {
    if (pagePreviews) {
      pagePreviews.stop();
      pagePreviews = null;
    }
  }

  /** Starts Page preview polling for one Local Space origin.
   * @param {string | null | undefined} origin
   */
  function startLocalPagePreviews(origin) {
    stopPagePreviews();
    if (!origin) return;
    try {
      pagePreviews = startPagePreviews(origin, {
        session: electron?.session,
        BrowserWindow: electron?.BrowserWindow,
        log: (/** @type {string} */ message) => ctx.log(message),
      });
    } catch (error) {
      ctx.log(
        "Page previews could not start:",
        /** @type {{ message?: string }} */ (error)?.message ?? error,
      );
    }
  }

  /**
   * Starts Page previews for the signed-in Local Space when none is running.
   *
   * A password-protected or multi-member Local Space cold-starts on the
   * sign-in page with no Host Session, so its start leaves no preview poller
   * behind. A later sign-in or a renewed session starts the poller once; a
   * stopped, stopping, or replaced Local Space is never polled.
   * @param {string} origin
   */
  function ensureLocalPagePreviews(origin) {
    if (pagePreviews !== null) return;
    if (origin !== ctx.localOrigin) return;
    if (ctx.quitting || ctx.spaceStopTask !== null || localSpaceStopped) return;
    startLocalPagePreviews(origin);
  }

  /**
   * Clears the cached address of a Local Space that is no longer answering.
   * @param {string | null | undefined} listening
   */
  function clearLocalSpaceAddress(listening) {
    ctx.localUrl = null;
    ctx.localOrigin = null;
    ctx.localListening = listening;
  }

  /** Forgets the address of a Local Space that is no longer answering. */
  function resetLocalSpaceAddress() {
    clearLocalSpaceAddress(undefined);
  }

  /** @param {boolean} needsStart */
  function setLocalSpaceNeedsStart(needsStart) {
    ctx.localSpaceNeedsStart = needsStart === true;
  }

  /** @param {import("./shell-context").LocalSpaceRefusalState | null} state */
  function setLocalSpaceRecovery(state) {
    ctx.localSpaceRecovery = state;
  }

  /** Forgets the address of a Local Space that is no longer answering. */
  function forgetLocalSpaceAddress() {
    stopPagePreviews();
    resetLocalSpaceAddress();
    const entry = ctx.spaces.get(selection.LOCAL_KEY);
    if (entry) entry.online = false;
  }

  /**
   * Points the saved Local Space view at the origin a start just printed.
   *
   * A view's navigation guard is closed over the origin it was created for, so
   * a start on a new port must replace it. Called after every successful start,
   * which also covers the retry path: a failed rebind on the new port leaves the
   * old entry, and Try again must not keep showing the address that stopped
   * answering.
   */
  function reconcileLocalSpaceEntry() {
    const entry = ctx.spaces.get(selection.LOCAL_KEY);
    if (!entry) return;
    const url = ctx.localUrl;
    const origin = selection.originKey(url);
    if (url === null || origin === null) return;
    if (entry.url !== url || entry.origin !== origin) {
      const view = entry.view;
      if (view && ctx.liveView(view)) {
        ctx.removeView?.(view);
        view.webContents.close();
      }
      entry.url = url;
      entry.origin = origin;
      entry.view = ctx.createView(url, entry);
      if (entry.view) ctx.watchTitle(entry);
    }
    // The child is new even when the address did not change; a page pointed at
    // the old child must load again before the next show.
    entry.online = false;
  }

  function computerEnv() {
    /** @type {NodeJS.ProcessEnv} */
    const env = {
      ...process.env,
      // Name both Neha data roots so the daemon can refuse them as working
      // folders or workspaces; the desktop process usually has no NEHA_HOME.
      NEHA_HOME: ctx.spaceHome(),
      NEHA_COMPUTER_HOME: ctx.computerHome(),
    };
    if (process.platform !== "win32") {
      // A desktop-launched daemon inherits the shell's minimal Finder/systemd
      // PATH. Add the login-shell locations tools are installed under so
      // `#!/usr/bin/env node` scripts (npx, dsh, local MCP servers) resolve.
      env.PATH = desktopPath(env.PATH, {
        platform: process.platform,
        home: process.env.HOME || os.homedir(),
        readdirSync: (dir) => fs.readdirSync(dir),
        join: path.join,
      });
    }
    delete env.NEHA_PUBLIC_URL;
    // The Local Computer daemon runs the User's commands; inherited relay
    // settings must not leak into them either.
    delete env.NEHA_RELAY_URL;
    delete env.NEHA_RELAY_TOKEN;
    // Direct relay settings travel only through the launch arguments.
    delete env.NEHA_DIRECT_RELAY;
    delete env.NEHA_DIRECT_RELAY_TOKEN;
    delete env.NEHA_DIRECT_CA_SHA256;
    delete env.NEHA_DIRECT_QAD_PORT;
    // The desktop-hosted sign-in channels belong to the Local Space child only.
    delete env.NEHA_DESKTOP_LOCAL_AUTH;
    delete env.NEHA_DESKTOP_STOP_ON_EOF;
    // A parent Bot shell's run credentials must never leak into a dev desktop's
    // own Local Computer daemon.
    delete env.NEHA_BOT_TOKEN;
    delete env.NEHA_SPACE_URL;
    delete env.NEHA_CHAT;
    delete env.NEHA_BOT_HOST;
    return env;
  }

  function spaceEnv() {
    /** @type {NodeJS.ProcessEnv} */
    const env = {
      ...process.env,
      NEHA_HOME: ctx.spaceHome(),
      // The bundled Space's `stdio` sandbox denies this directory. The CLI's
      // Computer resolver reads the same variable.
      NEHA_COMPUTER_HOME: ctx.computerHome(),
      // Only the bundled Local Space child may use the desktop sign-in
      // channels; an inherited shell value must not decide that for the child.
      NEHA_DESKTOP_LOCAL_AUTH: "1",
      // The shell closes this child's stdin to stop it gracefully, including on
      // Windows where taskkill would end it before its drain budget can run.
      NEHA_DESKTOP_STOP_ON_EOF: "1",
    };
    // The bundled Space is private. A shell configured for a public proxy must
    // not change its origin or cookie host.
    delete env.NEHA_PUBLIC_URL;
    // Remote Access decides both; a stale value in the shell's environment must
    // not leak into a Space that started without it.
    delete env.NEHA_TRUSTED_PROXIES;
    // The CLI reads NEHA_DOMAIN as another way to ask for an external origin,
    // and NEHA_MULTI_SPACE would make this Local Space multi-Space and disable
    // its dual origin. A shell that exports either cannot turn Remote Access on
    // behind the shell's back.
    delete env.NEHA_DOMAIN;
    delete env.NEHA_MULTI_SPACE;
    // Relay settings travel only through the launch arguments and token file;
    // a stale relay variable in the shell's environment never reaches a child.
    delete env.NEHA_RELAY_URL;
    delete env.NEHA_RELAY_TOKEN;
    // A parent Bot shell's run credentials must never leak into a dev desktop's
    // own Space process.
    delete env.NEHA_BOT_TOKEN;
    delete env.NEHA_SPACE_URL;
    delete env.NEHA_CHAT;
    delete env.NEHA_BOT_HOST;
    // Direct relay settings equally travel only through the launch arguments.
    delete env.NEHA_DIRECT_RELAY;
    delete env.NEHA_DIRECT_RELAY_TOKEN;
    delete env.NEHA_DIRECT_CA_SHA256;
    delete env.NEHA_DIRECT_QAD_PORT;
    return env;
  }

  // ---------------------------------------------------------------- selection ---

  /**
   * @returns {Promise<{ child: any, listening: string | undefined, setup: string | undefined, browser: string | undefined, directSlug?: string }>}
   */
  function startSpace() {
    return new Promise((resolve, reject) => {
      const binary = ctx.binaryPath();
      if (!fs.existsSync(binary)) {
        reject(new Error(`the Space binary was not found at ${binary}`));
        return;
      }
      const ui = ctx.uiDir();
      for (const file of ["index.html", "desktop.html", "spaces.html"]) {
        if (!fs.existsSync(path.join(ui, file))) {
          reject(new Error(`the client build is missing ${file} at ${ui}`));
          return;
        }
      }

      const remoteAccess = selection.remoteAccessConfig(ctx.model);
      const mode = remoteAccessMode(remoteAccess);
      const isRelay = remoteAccess.enabled && mode === "relay";
      const relayTokenFile =
        typeof ctx.relayTokenFile === "function"
          ? ctx.relayTokenFile()
          : path.join(
              typeof ctx.spaceHome === "function"
                ? ctx.spaceHome()
                : path.join(ctx.userDataDir(), "space"),
              "host",
              "relay-token",
            );
      let launch;
      try {
        launch = spaceLaunch(remoteAccess, ui, relayTokenFile);
        if (isRelay) {
          // A cold start launches a saved relay Space before any Remote Access
          // view or save runs. Prepare the token first so a legacy file is
          // migrated into the fence before the CLI reads the new path, and
          // never start the child with a token path that does not exist.
          const prepared =
            typeof ctx.prepareRelayToken === "function"
              ? ctx.prepareRelayToken()
              : typeof ctx.hasRelayToken === "function"
                ? { ok: ctx.hasRelayToken() === true }
                : { ok: false };
          if (prepared?.ok !== true) {
            throw new Error(
              prepared?.message || "Relay Remote Access needs a saved relay invite token.",
            );
          }
        }
      } catch (error) {
        reject(error);
        return;
      }
      /** @type {string | undefined} */
      let listening;
      /** @type {string | undefined} */
      let setup;
      /** @type {string | undefined} */
      let browser;
      /** @type {string | undefined} */
      let directSlug;
      let settled = false;
      let ready = false;
      let stderrText = "";
      let relayReset = false;
      /** The exit status, once Node reports it; `close` carries the same pair. */
      /** @type {{ code?: number | null, signal?: string | null } | null} */
      let exitStatus = null;
      /** Clears the child's relay state once, without touching a replacement. */
      const resetRelay = () => {
        if (!isRelay || relayReset) return;
        relayReset = true;
        ctx.relayReporter?.reset();
      };
      const invocation = cliInvocation(binary, launch.args);
      const child = spawn(invocation.command, invocation.args, {
        env: { ...ctx.spaceEnv(), ...invocation.env, ...launch.env },
        stdio: ["pipe", "pipe", "pipe"],
        windowsHide: true,
      });
      // Closing the stop pipe can race the child's exit; an EPIPE on stdin is
      // expected and must not become an uncaught stream error.
      child.stdin?.on?.("error", () => {});
      ctx.server = child;
      ctx.markLocalServiceStarted();
      if (isRelay) ctx.relayReporter?.connecting();

      const finish = () => {
        if (settled) return;
        settled = true;
        ready = true;
        clearTimeout(timer);
        resolve({ child, listening, setup, browser, directSlug });
      };
      /** Rejects a start whose child is gone, leaving classification to the caller. */
      /** @param {unknown} error */
      const rejectStart = (error) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (ctx.server === child) ctx.server = undefined;
        resetRelay();
        ctx.killTree(child);
        ctx.updateSleepPrevention?.();
        reject(error);
      };
      /**
       * Rejects only once `close` proves stderr finished draining.
       *
       * Node may emit `exit` before the last stderr bytes are readable, so the
       * complete diagnostic decides the class. Only a real port collision on a
       * pinned Remote Access port gets the actionable settings dialog; a
       * permission or unavailable-address failure stays a normal start failure.
       */
      /** @param {unknown} error */
      const failWhenClosed = (error) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (ctx.server === child) ctx.server = undefined;
        resetRelay();
        ctx.killTree(child);
        const code = exitStatus?.code ?? /** @type {{ code?: string }} */ (error)?.code;
        const refusal = parseStartupRefusal(stderrText, exitStatus?.code);
        if (refusal !== null) {
          setLocalSpaceRecovery(refusal);
          ctx.log("the local Space refused to open its saved data:", refusal.reason);
          ctx.updateSleepPrevention?.();
          const refused = /** @type {Error & { spaceRefused?: boolean, reason?: string }} */ (
            new Error("the local Space refused to open its saved data")
          );
          refused.spaceRefused = true;
          refused.reason = refusal.reason;
          reject(refused);
          return;
        }
        if (remoteAccess.enabled && mode === "proxy" && portConflict(stderrText, code)) {
          /** @type {{ portConflict?: boolean }} */ (error).portConflict = true;
          reportPortConflict(remoteAccess.port);
        }
        ctx.updateSleepPrevention?.();
        reject(error);
      };
      const timer = setTimeout(
        () => rejectStart(new Error("the Space did not start in time")),
        ctx.START_TIMEOUT_MS,
      );

      readline.createInterface({ input: child.stdout }).on("line", (/** @type {string} */ line) => {
        process.stdout.write(`[space] ${redactSetupLine(line)}\n`);
        // A replaced child can still drain stdout after exit; only the child the
        // shell currently owns may move the startup or relay state.
        if (ctx.server !== child) return;
        const parsed = parseStartupLine(line);
        if (!parsed) return;
        // Only a relay child's own status line moves the relay state; another
        // mode's output that happens to mention the phrase is ignored.
        if (isRelay && parsed.relay) {
          if (parsed.relay === "connected") {
            ctx.relayReporter?.connected(parsed.relayOrigin ?? "");
          } else if (parsed.relay === "disconnected") {
            ctx.relayReporter?.disconnected();
          } else if (parsed.relay === "auth_failed") {
            ctx.relayReporter?.authFailed();
          }
          return;
        }
        if (parsed.listening) {
          listening = parsed.listening;
          setTimeout(finish, ctx.READY_GRACE_MS);
        }
        if (parsed.setup) setup = parsed.setup;
        if (parsed.browser) browser = parsed.browser;
        if (parsed.direct === "ready" && parsed.directSlug) {
          directSlug = parsed.directSlug;
          ctx.log(`direct access is ready for ${directSlug}`);
        }
        if (parsed.directRelay) {
          ctx.log(`the direct relay is ${parsed.directRelay}`);
        }
      });
      child.stderr.on("data", (/** @type {Buffer | string} */ chunk) => {
        process.stderr.write(`[space] ${chunk}`);
        ctx.desktopLog.scope("space").error(String(chunk).trimEnd());
        stderrText = (stderrText + String(chunk)).slice(-STDERR_LIMIT);
      });
      child.once("error", (/** @type {unknown} */ error) => rejectStart(error));
      child.once(
        "exit",
        (/** @type {number | null} */ code, /** @type {string | null} */ signal) => {
          // Do not fail here: stderr may still be draining into the shell.
          exitStatus = { code, signal };
        },
      );
      child.once(
        "close",
        (/** @type {number | null} */ code, /** @type {string | null} */ signal) => {
          if (!settled) {
            exitStatus ??= { code, signal };
            const status = exitStatus;
            failWhenClosed(
              new Error(`the Space exited before it was ready (${status.code ?? status.signal})`),
            );
            return;
          }
          const owned = ctx.server === child;
          if (owned) ctx.server = undefined;
          if (ctx.server === undefined) resetRelay();
          // A child the shell did not stop took its address with it. Clearing the
          // cache makes the next open (or Remote Access retry) start a process
          // instead of returning a URL that no longer answers. A replacement child
          // already owning `ctx.server` keeps its own address.
          if (ready && ctx.spaceStopTask === null && ctx.server === undefined) {
            forgetLocalSpaceAddress();
            ctx.log(`the local Space exited unexpectedly (${code ?? signal})`);
            ctx.installMenu?.();
          }
          ctx.updateSleepPrevention?.();
        },
      );
    });
  }

  /** Tells the User why a pinned port failed and offers the settings that fix it.
   * @param {number} port
   */
  function reportPortConflict(port) {
    const copy = desktopMessages(ctx.effectiveLocale(), ctx.appIdentity?.productName);
    void ctx
      .showMessageDialog({
        type: "error",
        buttons: [copy.portConflictDismiss, copy.portConflictOpenSettings],
        defaultId: 1,
        cancelId: 0,
        noLink: true,
        message: copy.portConflictMessage(port),
        detail: copy.portConflictDetail,
      })
      .then((answer) => {
        if (answer.response === 1) ctx.showRemoteAccessSettings();
      })
      .catch(() => {});
  }

  /**
   * @param {string} loopback
   */
  async function discoverOrigin(loopback) {
    const response = await fetch(`${loopback}/`, { redirect: "manual" });
    if (!response.ok && !(response.status >= 300 && response.status < 400)) {
      throw new Error(`the Space did not answer at ${loopback} (${response.status})`);
    }
    const location = response.headers.get("location");
    if (location) return new URL(location, loopback).origin;
    return new URL(loopback).origin;
  }

  // ------------------------------------------------------------ desktop sign-in ---

  /** Every Set-Cookie value in one response, whether or not getSetCookie exists.
   * @param {SpaceResponse | null | undefined} response
   */
  function responseSetCookies(response) {
    const headers = response?.headers;
    if (!headers) return [];
    if (typeof headers.getSetCookie === "function") {
      const list = headers.getSetCookie();
      if (Array.isArray(list) && list.length > 0) return list;
    }
    if (Array.isArray(headers["set-cookie"])) return headers["set-cookie"];
    const combined =
      typeof headers.get === "function"
        ? headers.get("set-cookie")
        : (headers["set-cookie"] ?? null);
    if (typeof combined !== "string" || combined === "") return [];
    // A combined header separates cookies with a comma that starts the next
    // `Name=value` pair; an Expires date's comma never does.
    return combined.split(/,\s*(?=[^;,\s=]+=)/);
  }

  /**
   * Sends one Desktop sign-in request through the probe transport.
   *
   * Probe connects to loopback while preserving the `*.localhost` Host, so the
   * Desktop auth path works where Node's resolver cannot resolve that name.
   * @param {string} origin
   * @param {string} path
   * @param {Record<string, unknown>} payload
   */
  async function desktopAuthRequest(origin, path, payload) {
    if (typeof lib.sendSpaceRequest !== "function") {
      throw new Error("the Space request transport is unavailable");
    }
    return lib.sendSpaceRequest(origin, {
      method: "POST",
      path,
      headers: { accept: "application/json", "content-type": "application/json" },
      body: JSON.stringify(payload),
      timeout: DESKTOP_AUTH_TIMEOUT_MS,
    });
  }

  /** The Host Session cookie a desktop sign-in response sets, or null.
   * @param {SpaceResponse | null | undefined} response
   */
  function hostSessionCookieFromResponse(response) {
    for (const header of responseSetCookies(response)) {
      const cookie = parseSessionCookie(header);
      if (cookie !== null && selection.isHostCookie(cookie.name)) return cookie;
    }
    return null;
  }

  /**
   * Writes the Host Session cookie into the Local Space's Electron session.
   *
   * The cookie keeps its server-issued name, value, security attributes, and
   * lifetime; the shell always marks it HttpOnly and SameSite=Strict.
   * @param {string} origin
   * @param {SessionCookie | null} cookie
   */
  async function writeHostSessionCookie(origin, cookie) {
    if (cookie === null || !selection.isHostCookie(cookie.name)) return false;
    // A `__Host-` cookie is only valid over HTTPS; never downgrade it.
    if (cookie.name.startsWith("__Host-") && cookie.secure !== true) return false;
    const store = session?.defaultSession?.cookies;
    if (!store || typeof store.set !== "function") return false;
    /** @type {import("electron").CookiesSetDetails} */
    const details = {
      url: origin,
      name: cookie.name,
      value: cookie.value,
      path: "/",
      httpOnly: true,
      secure: cookie.secure === true,
      sameSite: "strict",
    };
    if (typeof cookie.maxAge === "number" && Number.isFinite(cookie.maxAge) && cookie.maxAge > 0) {
      details.expirationDate = Math.floor(Date.now() / 1000) + cookie.maxAge;
    }
    await store.set(details);
    return true;
  }

  /** Whether this Local Space already holds a Host Session cookie.
   * @param {string} origin
   */
  async function hasHostSessionCookie(origin) {
    const store = session?.defaultSession?.cookies;
    if (!store || typeof store.get !== "function") return false;
    const cookies = await store.get({ url: origin });
    return (
      Array.isArray(cookies) &&
      cookies.some((cookie) => selection.isHostCookie(cookie.name) && Boolean(cookie.value))
    );
  }

  /** Reads and validates the one-use desktop Session ticket for this origin.
   * @param {string} origin
   */
  function readDesktopSessionTicket(origin) {
    const file =
      typeof ctx.desktopSessionTicketFileFor === "function"
        ? ctx.desktopSessionTicketFileFor(origin)
        : null;
    if (typeof file !== "string" || file === "") return null;
    let body;
    try {
      body = JSON.parse(fs.readFileSync(file, "utf8"));
    } catch (error) {
      if (/** @type {{ code?: string }} */ (error)?.code === "ENOENT") {
        ctx.log("the Local Space has no desktop session ticket");
      } else {
        ctx.log(
          "the desktop session ticket could not be read:",
          /** @type {{ code?: string }} */ (error)?.code || "I/O error",
        );
      }
      return null;
    }
    if (!body || typeof body.ticket !== "string" || body.ticket === "") {
      ctx.log("the desktop session ticket is unreadable");
      return null;
    }
    let ticketOrigin = null;
    try {
      ticketOrigin = new URL(body.url).origin;
    } catch {
      ticketOrigin = null;
    }
    if (ticketOrigin !== origin) {
      ctx.log("the desktop session ticket belongs to another origin");
      return null;
    }
    return body.ticket;
  }

  /** Whether the User deliberately signed out of this origin during this child.
   * @param {string} origin
   */
  function explicitlySignedOut(origin) {
    return explicitlySignedOutOrigins.has(origin);
  }

  /** Exchanges the one-use desktop Session ticket for a Host Session cookie.
   * @param {unknown} origin
   */
  function exchangeDesktopSessionTicket(origin) {
    if (typeof origin !== "string" || origin === "" || explicitlySignedOut(origin)) {
      return Promise.resolve(false);
    }
    const pending = pendingTicketExchanges.get(origin);
    if (pending) return pending;
    const task = exchangeDesktopSessionTicketOnce(origin).finally(() => {
      if (pendingTicketExchanges.get(origin) === task) pendingTicketExchanges.delete(origin);
    });
    pendingTicketExchanges.set(origin, task);
    return task;
  }

  /** One ticket exchange; callers share it through `exchangeDesktopSessionTicket`.
   * @param {string} origin
   */
  async function exchangeDesktopSessionTicketOnce(origin) {
    const ticket = readDesktopSessionTicket(origin);
    if (ticket === null) return false;
    let response;
    try {
      response = await desktopAuthRequest(origin, hostEndpoints.sessionDesktop, { ticket });
    } catch (error) {
      ctx.log(
        "the Local Space desktop session could not be restored:",
        /** @type {{ name?: string }} */ (error)?.name || "request failed",
      );
      return false;
    }
    if (response.status < 200 || response.status >= 300) {
      ctx.log(`the Local Space refused the desktop session ticket (${response.status})`);
      return false;
    }
    const cookie = hostSessionCookieFromResponse(response);
    if (cookie === null) {
      ctx.log("the Local Space desktop session returned no Host Session cookie");
      return false;
    }
    try {
      if (!(await writeHostSessionCookie(origin, cookie))) {
        ctx.log("the Local Space desktop session returned no usable Host Session cookie");
        return false;
      }
    } catch (error) {
      ctx.log(
        "the Local Space Host Session cookie could not be saved:",
        /** @type {{ name?: string }} */ (error)?.name || "cookie error",
      );
      return false;
    }
    return true;
  }

  /**
   * Ensures the running Local Space has a Host Session cookie.
   *
   * An existing cookie is reused. When it is missing, the one-use desktop
   * Session ticket is exchanged once. Returns whether a cookie is now present.
   * @param {unknown} origin
   */
  function ensureLocalSession(origin) {
    if (typeof origin !== "string" || origin === "" || explicitlySignedOut(origin)) {
      return Promise.resolve(false);
    }
    const pending = pendingSessionEnsures.get(origin);
    if (pending) return pending;
    const task = ensureLocalSessionOnce(origin).finally(() => {
      if (pendingSessionEnsures.get(origin) === task) pendingSessionEnsures.delete(origin);
    });
    pendingSessionEnsures.set(origin, task);
    return task;
  }

  /** Checks for the cookie and, only when it is missing, exchanges the ticket.
   * @param {string} origin
   */
  async function ensureLocalSessionOnce(origin) {
    try {
      if (await hasHostSessionCookie(origin)) return true;
    } catch (error) {
      ctx.log(
        "the Local Space cookies could not be read:",
        /** @type {{ name?: string }} */ (error)?.name || "cookie error",
      );
    }
    return exchangeDesktopSessionTicket(origin);
  }

  /**
   * Creates the passwordless local owner from a fresh Space's Setup link.
   *
   * The Setup token stays in the request body; it never reaches a URL or a log
   * line. On success the Host Session cookie is written and the view can open
   * the app at `/`; on failure the caller keeps the normal Setup page.
   * @param {string} origin
   * @param {string} setupUrl
   */
  async function setupLocalDesktopAccount(origin, setupUrl) {
    const token = setupTokenFromUrl(setupUrl);
    if (token === null) {
      ctx.log("the Local Space Setup link carries no desktop setup token");
      return false;
    }
    let userInfo = null;
    try {
      userInfo = os.userInfo();
    } catch {
      userInfo = null;
    }
    const identity = desktopOwnerIdentity(userInfo);
    /** @type {string | null} */
    let spaceName = null;
    if (typeof ctx.detectedMachineName === "function") {
      try {
        const detected = ctx.detectedMachineName();
        if (typeof detected === "string" && detected.trim() !== "") {
          spaceName = detected.trim();
        }
      } catch (error) {
        ctx.log(
          "the computer name could not be detected for the Local Space name:",
          /** @type {{ name?: string }} */ (error)?.name || "detection failed",
        );
      }
    }
    /** @type {{ token: string, username: string, display_name: string, space_name?: string }} */
    const payload = {
      token,
      username: identity.username,
      display_name: identity.displayName,
    };
    if (spaceName !== null) payload.space_name = spaceName;
    let response;
    try {
      response = await desktopAuthRequest(origin, hostEndpoints.setupDesktop, payload);
    } catch (error) {
      ctx.log(
        "the Local Space desktop account could not be set up:",
        /** @type {{ name?: string }} */ (error)?.name || "request failed",
      );
      return false;
    }
    if (response.status < 200 || response.status >= 300) {
      ctx.log(`the Local Space refused the desktop account setup (${response.status})`);
      return false;
    }
    const cookie = hostSessionCookieFromResponse(response);
    if (cookie === null) {
      ctx.log("the Local Space desktop account setup returned no Host Session cookie");
      return false;
    }
    try {
      if (!(await writeHostSessionCookie(origin, cookie))) {
        ctx.log("the Local Space desktop account setup returned no usable Host Session cookie");
        return false;
      }
    } catch (error) {
      ctx.log(
        "the Local Space Host Session cookie could not be saved:",
        /** @type {{ name?: string }} */ (error)?.name || "cookie error",
      );
      return false;
    }
    ctx.log("the Local Space desktop account is ready");
    return true;
  }

  /**
   * Restores a refused Local Space session once from the desktop ticket, then
   * reloads the Local view. The guard keeps a rejected ticket from looping.
   * @param {string} origin
   */
  async function recoverLocalSession(origin) {
    if (unauthorizedRecoveryAttempts.has(origin) || explicitlySignedOut(origin)) return;
    unauthorizedRecoveryAttempts.add(origin);
    ctx.log("the Local Space session was refused; restoring it from the desktop ticket");
    const restored = await exchangeDesktopSessionTicket(origin);
    if (!restored) {
      ctx.log("the Local Space session could not be restored from its ticket");
      return;
    }
    // A restart or reconnect may have replaced the Local origin while the
    // ticket exchange ran; never reload a view for the old one.
    if (origin !== ctx.localOrigin) return;
    ensureLocalPagePreviews(origin);
    const entry = ctx.spaces.get(selection.LOCAL_KEY);
    const contents = entry?.view?.webContents;
    if (!contents || contents.isDestroyed?.() || typeof contents.reload !== "function") return;
    try {
      await contents.reload();
    } catch {}
  }

  /**
   * The session-probe routes whose 401 may mean the Local Host Session expired.
   * @type {Set<string>}
   */
  const SESSION_PROBE_PATHS = new Set([
    spaceEndpoints.me,
    hostEndpoints.me,
    spaceEndpoints.spaceBootstrap,
  ]);

  /**
   * The Local sign-in routes whose 2xx response may establish a Host Session.
   * @type {Set<string>}
   */
  const SIGN_IN_PATHS = new Set([
    hostEndpoints.login,
    hostEndpoints.loginAuthenticator,
    hostEndpoints.setup,
    hostEndpoints.passkeysLoginFinish,
  ]);

  /**
   * Watches Local Space responses for a sign-in, a refused session probe, or a
   * sign-out.
   *
   * Only a GET 401 on a session-probe route can restore the session. A 2xx
   * `POST /api/host/logout` marks the origin as explicitly signed out so later
   * 401s never silently sign the User back in. A 2xx sign-in that establishes
   * the Host Session starts Page previews when the cold start left them off.
   * @param {{ statusCode?: unknown, url?: unknown, method?: unknown, responseHeaders?: unknown } | null | undefined} details
   */
  function observeLocalSessionResponse(details) {
    const status = details?.statusCode;
    const origin = selection.originKey(details?.url);
    if (origin === null || origin !== ctx.localOrigin) return;
    const pathname = requestPathname(details?.url);
    if (pathname === null) return;
    const method = String(details?.method ?? "").toUpperCase();
    if (
      method === "POST" &&
      pathname === hostEndpoints.logout &&
      typeof status === "number" &&
      status >= 200 &&
      status < 300
    ) {
      explicitlySignedOutOrigins.add(origin);
      return;
    }
    if (
      method === "POST" &&
      typeof status === "number" &&
      status >= 200 &&
      status < 300 &&
      SIGN_IN_PATHS.has(pathname) &&
      responseSetsHostSession(details?.responseHeaders)
    ) {
      ensureLocalPagePreviews(origin);
      return;
    }
    if (status !== 401 || method !== "GET") return;
    if (!SESSION_PROBE_PATHS.has(pathname)) return;
    if (explicitlySignedOut(origin)) return;
    void recoverLocalSession(origin);
  }

  /**
   * Watches Local Space responses for sign-ins, sign-outs, and refused sessions.
   *
   * Registered on the first Local Space start rather than at module load, when
   * Electron's default session does not exist yet.
   */
  function installLocalSessionRecovery() {
    if (sessionRecoveryInstalled) return;
    const webRequest = session?.defaultSession?.webRequest;
    if (typeof webRequest?.onHeadersReceived !== "function") return;
    sessionRecoveryInstalled = true;
    webRequest.onHeadersReceived((details, callback) => {
      if (details?.responseHeaders) callback({ responseHeaders: details.responseHeaders });
      else callback({});
      observeLocalSessionResponse(details);
    });
  }

  /**
   * @param {SpaceChild | null | undefined} child
   * @param {NodeJS.Signals} [signal]
   */
  function killTree(child, signal = "SIGTERM") {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    if (process.platform === "win32" && child.pid) {
      spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
      });
      return;
    }
    child.kill(signal);
  }

  /**
   * @param {SpaceChild | null | undefined} child
   */
  function waitForChildClose(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
    return new Promise((resolve) => child.once("close", resolve));
  }

  /**
   * Asks the Space child to stop gracefully.
   *
   * On Windows `taskkill /T /F` would end the process tree before the Space
   * can drain in-flight work, so the shell closes the child's stdin instead;
   * the child was launched with `NEHA_DESKTOP_STOP_ON_EOF=1` and stops through
   * its drain path. POSIX keeps SIGTERM. A child with no stdin stop pipe falls
   * back to the platform kill.
   * @param {SpaceChild | null | undefined} child
   */
  function stopChildGracefully(child) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    if (process.platform === "win32" && child.stdin && typeof child.stdin.end === "function") {
      try {
        child.stdin.end();
        return;
      } catch {
        // Fall through to the platform kill if the pipe is already unusable.
      }
    }
    ctx.killTree(child);
  }

  /** @param {number | undefined} stopTimeoutMs */
  function stopTimeoutFor(stopTimeoutMs) {
    const requested =
      stopTimeoutMs !== undefined && Number.isFinite(stopTimeoutMs) && stopTimeoutMs >= 0
        ? stopTimeoutMs
        : ctx.SPACE_STOP_TIMEOUT_MS;
    // User quit always wins: an update's longer patience cannot hold up a quit.
    return ctx.userQuitting && requested > ctx.SPACE_STOP_TIMEOUT_MS
      ? ctx.SPACE_STOP_TIMEOUT_MS
      : requested;
  }

  /**
   * Adjusts the deadline of the stop already in flight without signalling the
   * child again. A longer request extends the wait (an update joining an
   * ordinary stop); a shorter request shortens it (a user quit joining an
   * update).
   * @param {{ timeoutMs: number, deadline: number, arm?: (remainingMs: number) => void }} stop
   * @param {number} timeoutMs
   */
  function retimeStop(stop, timeoutMs) {
    if (timeoutMs === stop.timeoutMs) return;
    const now = DateImpl.now();
    const requestedDeadline = now + timeoutMs;
    const deadline =
      timeoutMs > stop.timeoutMs
        ? Math.max(stop.deadline, requestedDeadline)
        : Math.min(stop.deadline, requestedDeadline);
    stop.timeoutMs = timeoutMs;
    stop.deadline = deadline;
    stop.arm?.(Math.max(0, deadline - now));
  }

  /**
   * @param {SpaceChild | null | undefined} child
   * @param {number} [timeoutMs]
   * @param {{ arm?: (remainingMs: number) => void } | null} [stop]
   */
  async function closeSpace(child, timeoutMs = ctx.SPACE_STOP_TIMEOUT_MS, stop = null) {
    const closed = ctx.waitForChildClose(child);
    stopChildGracefully(child);
    /** @type {ReturnType<typeof setTimeout> | undefined} */
    let timer;
    /** @type {() => void} */
    let finishTimeout = () => {};
    const timedOut = new Promise((resolve) => {
      finishTimeout = () => resolve(false);
    });
    const arm = (/** @type {number} */ remainingMs) => {
      if (timer !== undefined) clearTimeout(timer);
      timer = setTimeout(
        () => {
          timer = undefined;
          if (stop) stop.arm = undefined;
          finishTimeout();
        },
        Math.max(0, remainingMs),
      );
    };
    if (stop) stop.arm = arm;
    arm(timeoutMs);
    const stopped = await Promise.race([closed.then(() => true), timedOut]);
    if (stop) stop.arm = undefined;
    if (timer !== undefined) clearTimeout(timer);
    if (stopped) return;
    ctx.log("the local Space did not stop in time; killing it");
    ctx.killTree(child, "SIGKILL");
    await Promise.race([closed, new Promise((resolve) => setTimeout(resolve, 1_000))]);
  }

  /** @param {number} [stopTimeoutMs] */
  function stopSpace(stopTimeoutMs) {
    stopPagePreviews();
    // A stale origin stays readable after the child is gone; remember the stop
    // so a late sign-in or ticket response can never restart preview polling.
    localSpaceStopped = true;
    if (ctx.spaceStopTask !== null) {
      // A joining caller without an explicit timeout keeps the in-flight
      // stop's deadline; only a caller that names a timeout may adjust it.
      if (stopTimeoutMs !== undefined && activeStop && activeStop.task === ctx.spaceStopTask) {
        retimeStop(activeStop, stopTimeoutFor(stopTimeoutMs));
      }
      return ctx.spaceStopTask;
    }
    const requestedTimeout = stopTimeoutFor(stopTimeoutMs);
    const child = ctx.server;
    if (!child || child.exitCode !== null || child.signalCode !== null) {
      ctx.server = undefined;
      ctx.relayReporter?.reset();
      // A user stop (or quit) is not a failed restart waiting to retry.
      setLocalSpaceNeedsStart(false);
      ctx.updateSleepPrevention?.();
      return Promise.resolve();
    }
    const stop = {
      task: /** @type {Promise<void> | null} */ (null),
      timeoutMs: requestedTimeout,
      deadline: DateImpl.now() + requestedTimeout,
      arm: /** @type {((remainingMs: number) => void) | undefined} */ (undefined),
    };
    const task = ctx.closeSpace(child, requestedTimeout, stop).finally(() => {
      if (ctx.server === child) ctx.server = undefined;
      // A reset before `ctx.server` is gone would report a running Space with no
      // relay state, which the launcher renders as a pending pause.
      if (ctx.server === undefined) ctx.relayReporter?.reset();
      if (activeStop === stop) activeStop = null;
      if (ctx.spaceStopTask === task) ctx.spaceStopTask = null;
      setLocalSpaceNeedsStart(false);
      ctx.updateSleepPrevention?.();
    });
    stop.task = task;
    activeStop = stop;
    ctx.spaceStopTask = task;
    return task;
  }

  /**
   * Shares the one Local Space start in flight.
   *
   * Two callers that both find no address (a menu open and a Remote Access
   * restart, say) must not each spawn a child: the second waits on the first's
   * promise, and only that promise writes `ctx.server` and the cached origin.
   */
  async function ensureLocalSpace({ fromRestart = false } = {}) {
    if (ctx.quitting) throw new Error("Neha is quitting");
    // A recovery that is moving database files owns the Local Space; an open
    // arriving meanwhile must not start a child against a missing database.
    if (ctx.localSpaceRestoreTask !== null) await ctx.localSpaceRestoreTask;
    if (ctx.localRecoveryTask !== null) await ctx.localRecoveryTask;
    // A restart replaces the address; an open that arrives while it is between
    // stop and start must wait for the new origin instead of resuming the old one.
    if (restartTask !== null && !fromRestart) {
      await restartTask;
      if (ctx.localUrl) {
        await ensureLocalSession(ctx.localOrigin);
        ctx.resumeLocalComputer();
        return ctx.localUrl;
      }
      if (startTask !== null) return startTask;
    }
    if (ctx.localUrl) {
      // A page opened after the cookie was cleared (or a fresh app profile)
      // restores the Host Session from the one-use ticket before it loads.
      await ensureLocalSession(ctx.localOrigin);
      // A Local Space that is already running still owns this computer: a
      // daemon that dropped while another Space was shown must come back.
      ctx.resumeLocalComputer();
      return ctx.localUrl;
    }
    if (startTask !== null) return startTask;
    const start = startLocalSpaceOnce();
    const guarded = start.finally(() => {
      if (startTask === guarded) startTask = null;
    });
    startTask = guarded;
    return guarded;
  }

  /** Stops the child a half-finished start left up.
   * @param {{ child?: SpaceChild | null } | null | undefined} started
   */
  async function releaseStartedChild(started) {
    stopPagePreviews();
    if (started?.child) {
      if (ctx.server === started.child) ctx.server = undefined;
      await closeSpace(started.child);
    }
  }

  /** Stops the child a half-finished start left up, then reports the quit.
   * @param {{ child?: SpaceChild | null } | null | undefined} started
   */
  async function abortStart(started) {
    await releaseStartedChild(started);
    throw new Error("Neha is quitting");
  }

  /** Starts the bundled Local Space once and remembers the page it serves. */
  async function startLocalSpaceOnce() {
    if (ctx.quitting) throw new Error("Neha is quitting");
    localSpaceStopped = false;
    ctx.log("starting the local Space");
    const started = await ctx.startSpace();
    if (ctx.quitting) await abortStart(started);
    const listening = started.listening;
    if (listening === undefined) {
      await releaseStartedChild(started);
      throw new Error("the Local Space did not print its listening address");
    }
    ctx.log(`the Space is ready at ${listening}`);
    const origin = await ctx.discoverOrigin(listening);
    if (ctx.quitting) await abortStart(started);
    ctx.log(`the browser origin is ${origin}`);
    ctx.localOrigin = origin;
    ctx.localListening = listening;
    // A fresh child prints a one-time Setup link: the desktop exchanges its
    // token for the passwordless local owner and a Host Session so the view
    // opens the app instead of Setup. An already initialized Space restores a
    // missing Host Session from the one-use desktop ticket. A failure leaves
    // the normal page (Setup or the signed-out page) for the User.
    unauthorizedRecoveryAttempts.clear();
    explicitlySignedOutOrigins.clear();
    installLocalSessionRecovery();
    let localUrl;
    let sessionReady;
    if (started.setup) {
      const ready = await setupLocalDesktopAccount(origin, started.setup);
      if (ctx.quitting) await abortStart(started);
      sessionReady = ready;
      localUrl = ready ? `${origin}/` : startupUrl(started, origin);
    } else {
      sessionReady = await ensureLocalSession(origin);
      if (ctx.quitting) await abortStart(started);
      localUrl = `${origin}/`;
    }
    // A child that exited while the session exchange ran took its origin with
    // it; never point the shell at an address that no longer answers.
    if (ctx.localOrigin !== origin) {
      throw new Error("the Space closed before its session was ready");
    }
    ctx.localUrl = localUrl;
    // Page previews authenticate with the Host Session; start polling only once
    // the setup or ticket exchange has established it.
    if (sessionReady) startLocalPagePreviews(origin);
    // A start on a new port must replace a view whose guard still names the old
    // one; this also reconciles the entry after a failed rebind is retried.
    reconcileLocalSpaceEntry();
    ctx.resumeLocalComputer();
    ctx.markLocalServiceStarted();
    setLocalSpaceNeedsStart(false);
    // The child opened its saved data, so an earlier refusal no longer holds.
    setLocalSpaceRecovery(null);
    ctx.updateSleepPrevention?.();
    return ctx.localUrl;
  }

  /**
   * Applies changed Remote Access settings to a running Local Space, one at a
   * time.
   *
   * The port and the injected environment are fixed when the child starts, so a
   * saved change means one stop and one start, in that order. Nothing is
   * restarted when the Space is stopped: the next ordinary start reads the
   * saved settings. The Local Space page reloads at the address the new start
   * prints, and the Local Computer consent resumes through `ensureLocalSpace`.
   */
  function restartLocalSpace() {
    // A save and the menu's Turn off may overlap; each queued restart runs
    // after the previous one finishes, so only one child is ever started at a
    // time and the last one is the child the shell owns.
    const task = (restartTask ?? Promise.resolve()).then(
      runRestartLocalSpace,
      runRestartLocalSpace,
    );
    restartTask = task.then(
      () => undefined,
      () => undefined,
    );
    pendingRestart = task;
    void task
      .finally(() => {
        if (pendingRestart === task) pendingRestart = null;
      })
      .catch(() => {});
    return task;
  }

  async function runRestartLocalSpace() {
    const aborting = () => ctx.quitting || ctx.localSpaceRestoreTask !== null;
    // Never stop a child another caller is still starting: wait for that
    // caller's start to finish (or fail) first, then take ownership.
    if (startTask !== null) await startTask.catch(() => {});
    // Quitting, updating, or restoring wins over a settings change: cleanup
    // stops what is running instead of this restart replacing it.
    if (aborting()) return false;
    if (!ctx.server) {
      ctx.updateSleepPrevention?.();
      return false;
    }
    ctx.log("restarting the local Space to apply Remote Access settings");
    // The Local Computer daemon talks to the Space this restart ends. Its
    // watcher would otherwise hold a cookie for an origin that no longer runs.
    const controller = ctx.computerControllers.get(selection.LOCAL_KEY);
    if (controller) await ctx.stopController(controller);
    if (aborting()) return false;
    await ctx.stopSpace();
    forgetLocalSpaceAddress();
    if (aborting()) return false;
    try {
      // The start reconciles the saved entry and its view with the origin it
      // printed, so a retry on a new port never keeps the address it lost.
      await ctx.ensureLocalSpace({ fromRestart: true });
    } catch (error) {
      // During quit/update/restore cleanup already has (or is about to have)
      // the child; remembering a retry would only resurrect it later.
      if (aborting()) throw error;
      // The Space is stopped because a restart failed; the next save of any
      // Remote Access state (a new port, or Off) must start it again.
      setLocalSpaceNeedsStart(true);
      forgetLocalSpaceAddress();
      if (ctx.clearActiveSpace(selection.LOCAL_KEY)) {
        await ctx.showLauncher();
      }
      throw error;
    }
    if (aborting()) return false;
    if (ctx.activeKey === selection.LOCAL_KEY && ctx.spaces.has(selection.LOCAL_KEY)) {
      // The replacement view loads its first page at the reconciled origin.
      await ctx.showSpace(selection.LOCAL_KEY, null, false, { fromRestart: true });
    }
    ctx.installMenu();
    ctx.applyWindowTitle?.();
    ctx.updateSleepPrevention?.();
    return true;
  }

  /** A stopped Local Space must be started again after an aborted install. */
  function recoverLocalSpaceAfterAbortedInstall() {
    const pendingCleanup = ctx.cleanupTask;
    ctx.invalidateCleanup();
    void ctx.stopController(ctx.computerController(selection.LOCAL_KEY));
    stopPagePreviews();
    clearLocalSpaceAddress(null);
    // An aborted update leaves the Local Space stopped on purpose; a Remote
    // Access save must not treat that as a failed restart waiting to retry.
    setLocalSpaceNeedsStart(false);
    const entry = ctx.spaces.get(selection.LOCAL_KEY);
    if (entry) {
      ctx.spaces.delete(selection.LOCAL_KEY);
      entry.view?.webContents.close();
    }
    if (ctx.clearActiveSpace(selection.LOCAL_KEY)) {
      if (ctx.mainWindow) ctx.showLauncher();
      else ctx.installMenu();
    }
    if (ctx.localRecoveryTask === null && pendingCleanup !== null) {
      const recovery = pendingCleanup
        .then(
          () => {},
          () => {},
        )
        .finally(() => {
          if (ctx.localRecoveryTask === recovery) ctx.localRecoveryTask = null;
          ctx.resumeComputerControllers();
        });
      ctx.localRecoveryTask = recovery;
    } else {
      ctx.resumeComputerControllers();
    }
  }

  /**
   * Opens the Local Space.
   *
   * This machine is the Local Space's execution environment, not an optional
   * device: opening the Space always starts its Local Computer. The old saved
   * preference is written true once so older shells read a consistent model, but
   * nothing gates the daemon on it any more.
   */
  async function openLocalSpace() {
    const fresh = ctx.localUrl === null;
    if (fresh) {
      // The start below resumes this computer only after the old daemon is
      // gone; resuming while its close is still in flight would no-op.
      await ctx.stopController(ctx.computerController(selection.LOCAL_KEY));
      ctx.writeModel(selection.withLocal(ctx.model, { localComputer: true }));
    }
    await ctx.showSpace(selection.LOCAL_KEY);
    ctx.log(`opened the local Space at ${ctx.localOrigin}`);
  }

  return {
    closeSpace,
    computerEnv,
    discoverOrigin,
    ensureLocalSession,
    ensureLocalSpace,
    exchangeDesktopSessionTicket,
    killTree,
    localSpaceTransitionsPending,
    openLocalSpace,
    recoverLocalSpaceAfterAbortedInstall,
    resetLocalSpaceAddress,
    restartLocalSpace,
    setLocalSpaceNeedsStart,
    setLocalSpaceRecovery,
    spaceEnv,
    startSpace,
    stopSpace,
    waitForChildClose,
    waitForLocalSpaceTransitions,
  };
}

// The launch rules stay callable without an Electron shell: the tests exercise
// the exact arguments and environment a pinned Remote Access start uses.
module.exports = Object.assign(createLocalSpace, {
  desktopOwnerIdentity,
  desktopPath,
  parseSessionCookie,
  portConflict,
  redactSetupLine,
  requestPathname,
  responseSetsHostSession,
  setupTokenFromUrl,
  spaceLaunch,
});
