// Direct (self-hosted P2P) Spaces.
//
// One `neha bridge` child process keeps one direct Space reachable from the
// shell. The bridge owns the pairing credential and a loopback listener with a
// fresh port and gate cookie on every start; the shell keeps the Space's stable
// canonical origin in the saved list, sets the gate and session cookies on the
// exact bridge origin, and loads the bridge address. Neither the connect code
// nor the session token ever reaches argv, a URL, or a log line.

const selection = require("./selection");

/** How long a first pairing may take: pairing waits up to 30 seconds, then the bridge starts. */
const PAIR_TIMEOUT_MS = 45_000;
/** How long restarting a saved pairing may take before the bridge is killed. */
const START_TIMEOUT_MS = 20_000;
/** How often the shell looks for the descriptor the bridge writes atomically. */
const DESCRIPTOR_POLL_MS = 50;
/** How long one bridge child may take to stop before it is killed outright. */
const STOP_TIMEOUT_MS = 5_000;
/** The longest descriptor or code file the shell accepts. */
const PRIVATE_FILE_LIMIT = 64 * 1024;
const GATE_COOKIE_NAME = "_neha_bridge_gate";
const COOKIE_NAME_PATTERN = /^[A-Za-z0-9_-]+$/;
const COOKIE_VALUE_PATTERN = /^[A-Za-z0-9_-]+$/;
const STATE_FILE_PATTERN = /^([a-z0-9]+)\.state\.json$/;

/** @typedef {import("./shell-context").ShellContext} ShellContext */
/** @typedef {{ version: 1, url: string, peerOrigin: string, slug: string, origin: string, gate: string, cookieName: string, token: string | null, account: { display_name?: string } | null, space: { id?: string, address?: string, name?: string } }} BridgeDescriptor */
/** @typedef {{ key: string, slug: string, child: any, descriptor: BridgeDescriptor, url: string, origin: string, stateFile: string, descriptorFile: string, tokenSet: boolean, stopping: boolean }} BridgeHandle */

/** @param {unknown} error */
function messageOf(error) {
  return /** @type {{ message?: string }} */ (error)?.message || String(error);
}

/**
 * Reads one `name=value` cookie header the bridge descriptor carries.
 * @param {unknown} value
 * @returns {{ name: string, value: string } | null}
 */
function parseCookieHeader(value) {
  if (typeof value !== "string") return null;
  const text = value.trim();
  const separator = text.indexOf("=");
  if (separator <= 0) return null;
  const name = text.slice(0, separator).trim();
  const secret = text.slice(separator + 1).trim();
  if (!COOKIE_NAME_PATTERN.test(name) || !COOKIE_VALUE_PATTERN.test(secret)) return null;
  return { name, value: secret };
}

/**
 * Validates the private descriptor `neha bridge` wrote.
 *
 * Every field the shell acts on is checked against the bridge contract: the
 * loopback origin is `http://neha-peer-<slug>.localhost:<port>`, its canonical
 * peer origin is `https://<slug>.p2p.neha.invalid`, and the gate cookie is the
 * bridge capability. A malformed descriptor is refused rather than partially
 * trusted.
 *
 * @param {unknown} value
 * @returns {BridgeDescriptor}
 */
function parseDescriptor(value) {
  if (typeof value !== "object" || value === null) {
    throw new Error("the direct bridge descriptor is not an object");
  }
  const raw = /** @type {Record<string, any>} */ (value);
  if (raw.version !== 1) {
    throw new Error("the direct bridge descriptor has an unsupported version");
  }
  if (typeof raw.url !== "string" || typeof raw.peer_origin !== "string") {
    throw new Error("the direct bridge descriptor is incomplete");
  }
  let bridge;
  try {
    bridge = new URL(raw.url);
  } catch {
    throw new Error("the direct bridge descriptor names an invalid address");
  }
  if (
    bridge.protocol !== "http:" ||
    bridge.username ||
    bridge.password ||
    (bridge.pathname !== "/" && bridge.pathname !== "") ||
    bridge.search ||
    bridge.hash
  ) {
    throw new Error("the direct bridge descriptor names an invalid address");
  }
  const host = /^neha-peer-([a-z0-9]+)\.localhost$/.exec(bridge.hostname);
  if (host === null || bridge.port === "") {
    throw new Error("the direct bridge descriptor is not a local bridge address");
  }
  const slug = host[1];
  let peer;
  try {
    peer = new URL(raw.peer_origin);
  } catch {
    throw new Error("the direct bridge descriptor names an invalid peer origin");
  }
  if (
    peer.protocol !== "https:" ||
    peer.username ||
    peer.password ||
    (peer.pathname !== "/" && peer.pathname !== "") ||
    peer.search ||
    peer.hash ||
    peer.hostname !== `${slug}.p2p.neha.invalid`
  ) {
    throw new Error("the direct bridge descriptor names an invalid peer origin");
  }
  const gate = parseCookieHeader(raw.gate_cookie);
  if (gate === null || gate.name !== GATE_COOKIE_NAME) {
    throw new Error("the direct bridge descriptor has no bridge gate");
  }
  if (typeof raw.cookie_name !== "string" || !COOKIE_NAME_PATTERN.test(raw.cookie_name)) {
    throw new Error("the direct bridge descriptor has no session cookie name");
  }
  /** @type {string | null} */
  let token = null;
  if (raw.token !== null && raw.token !== undefined) {
    if (
      typeof raw.token !== "string" ||
      raw.token === "" ||
      raw.token.length > 8 * 1024 ||
      !COOKIE_VALUE_PATTERN.test(raw.token)
    ) {
      throw new Error("the direct bridge descriptor has an invalid session");
    }
    token = raw.token;
  }
  /** @type {{ id?: string, address?: string, name?: string }} */
  const space = {};
  if (typeof raw.space === "object" && raw.space !== null) {
    const source = /** @type {Record<string, any>} */ (raw.space);
    for (const field of ["id", "address", "name"]) {
      const item = source[field];
      if (typeof item === "string" && item.trim() !== "" && item.length <= 512) {
        space[/** @type {"id" | "address" | "name"} */ (field)] = item.trim();
      }
    }
  }
  /** @type {{ display_name?: string } | null} */
  let account = null;
  if (typeof raw.account === "object" && raw.account !== null) {
    const displayName = raw.account.display_name;
    account =
      typeof displayName === "string" && displayName.trim() !== "" && displayName.length <= 512
        ? { display_name: displayName.trim() }
        : {};
  }
  return {
    version: 1,
    url: bridge.origin,
    peerOrigin: `https://${slug}.p2p.neha.invalid`,
    slug,
    origin: bridge.origin,
    gate: gate.value,
    cookieName: raw.cookie_name,
    token,
    account,
    space,
  };
}

/**
 * The environment one `neha bridge` child starts with.
 *
 * The P2P client identity lives under the shell's own Computer profile, so the
 * bridge, the Local Computer pairing commands, and the Space's direct endpoint
 * all use the same machine identity. Inherited proxy, relay, or direct-relay
 * settings never decide a bridge's transport behind the shell's back.
 * @param {ShellContext} ctx
 * @param {NodeJS.ProcessEnv} env
 */
function bridgeEnv(ctx, env) {
  /** @type {NodeJS.ProcessEnv} */
  const next = {
    ...env,
    NEHA_COMPUTER_HOME: ctx.computerHome(),
    NEHA_HOME: ctx.spaceHome(),
  };
  for (const name of [
    "NEHA_PUBLIC_URL",
    "NEHA_TRUSTED_PROXIES",
    "NEHA_DOMAIN",
    "NEHA_MULTI_SPACE",
    "NEHA_RELAY_URL",
    "NEHA_RELAY_TOKEN",
    "NEHA_DIRECT_RELAY",
    "NEHA_DIRECT_RELAY_TOKEN",
    "NEHA_DIRECT_CA_SHA256",
    "NEHA_DIRECT_QAD_PORT",
    "NEHA_DIRECT_SESSION_FILE",
    "NEHA_DESKTOP_LOCAL_AUTH",
  ]) {
    delete next[name];
  }
  return next;
}

/**
 * Reduces one child diagnostic to one safe sentence.
 *
 * The connect code is a bearer credential and a long opaque run could be a
 * token; both are redacted before a line can reach a log or the launcher.
 * @param {unknown} text
 */
function safeBridgeDetail(text) {
  const lines = String(text ?? "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line !== "");
  let line = lines.at(-1) ?? "";
  line = line
    .replace(/neha-connect\/1:[A-Za-z0-9_-]+/g, "neha-connect/1:<redacted>")
    .replace(/_neha_bridge_gate=[^\s;,]+/g, "_neha_bridge_gate=<redacted>")
    .replace(/[A-Za-z0-9_-]{40,}/g, "<redacted>");
  return line.length > 300 ? `${line.slice(0, 300)}…` : line;
}

/**
 * @param {import("./shell-context").ShellDeps} deps
 */
function createDirect({ ctx, electron, lib }) {
  const { fs, path, process, randomBytes, spawn, cliInvocation } = lib;
  const { session } = electron;

  /** Every running bridge child, including one still pairing. */
  const children = new Set();
  /** One running bridge per stable direct Space key (its canonical peer origin). */
  /** @type {Map<string, BridgeHandle>} */
  const bridges = new Map();
  /** Bridge starts in flight, shared by concurrent callers. */
  /** @type {Map<string, Promise<{ key: string, url: string }>>} */
  const pendingStarts = new Map();
  /** A pairing request in flight; one connect code is spent at a time. */
  /** @type {Promise<void> | null} */
  let pairTask = null;

  /**
   * @param {"DIRECT_BRIDGE_TIMEOUT_MS" | "DIRECT_DESCRIPTOR_POLL_MS" | "DIRECT_STOP_TIMEOUT_MS"} name
   * @param {number} fallback
   */
  function timeoutFor(name, fallback) {
    const value = Number(ctx[name]);
    return Number.isFinite(value) && value > 0 ? value : fallback;
  }

  /**
   * One direct Space's isolated, persistent Electron session partition.
   *
   * The bridge gate cookie and the Host Session cookie live in a partition
   * named for the Space's stable slug, never in defaultSession, so a direct
   * Space's credentials cannot be sent to another Space or the Local Space.
   * @param {string} slug
   * @returns {import("electron").Session | null}
   */
  function partitionSessionFor(slug) {
    if (typeof session?.fromPartition === "function") {
      return session.fromPartition(`persist:direct-${slug}`);
    }
    return session?.defaultSession ?? null;
  }

  /**
   * The isolated Electron session a direct Space's view and cookies use, or
   * null for anything that is not a direct Space.
   * @param {import("./selection").DirectEntry | null | undefined} direct
   * @returns {import("electron").Session | null}
   */
  function directSessionFor(direct) {
    if (!direct || typeof direct.peerOrigin !== "string") return null;
    const match = /^https:\/\/([a-z0-9]+)\.p2p\.neha\.invalid$/.exec(direct.peerOrigin);
    return match ? partitionSessionFor(match[1]) : null;
  }

  function directDirectory() {
    const dir = path.join(ctx.userDataDir(), "direct");
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    const stats = fs.lstatSync(dir);
    if (stats.isSymbolicLink() || !stats.isDirectory()) {
      throw new Error("the direct Space directory is not a directory");
    }
    try {
      fs.chmodSync(dir, 0o700);
    } catch {
      // A platform without POSIX modes still keeps the profile directory private.
    }
    return dir;
  }

  /** @param {string} file */
  function removePrivateFile(file) {
    try {
      fs.rmSync(file, { force: true });
    } catch {
      // A leftover staging file names no secret the shell has not already used.
    }
  }

  /**
   * Writes one private staging file with mode 0600 and fsyncs it.
   * @param {string} file
   * @param {string} text
   */
  function writePrivateFile(file, text) {
    const descriptor = fs.openSync(file, "wx", 0o600);
    try {
      fs.writeFileSync(descriptor, text, "utf8");
      fs.fsyncSync(descriptor);
    } finally {
      fs.closeSync(descriptor);
    }
    try {
      fs.chmodSync(file, 0o600);
    } catch {}
  }

  /**
   * Replaces one private file atomically. The bridge child reads the session
   * copy only to renew a relay grant; it never appears on argv or in a log.
   * @param {string} file
   * @param {string} text
   */
  function writeSessionFile(file, text) {
    const staging = `${file}.${process.pid}.tmp`;
    removePrivateFile(staging);
    writePrivateFile(staging, text);
    fs.renameSync(staging, file);
  }

  /**
   * The Host session the bridge may renew its Space's relay grant with.
   *
   * It is already in the Space's Electron partition; the bridge child gets a
   * private copy because it has no Electron cookie store of its own. This
   * only applies to a direct pairing whose bridge is already running.
   * @param {{ slug: string, stateFile: string }} paths
   */
  async function sessionTokenForBridge(paths) {
    try {
      const state = JSON.parse(fs.readFileSync(paths.stateFile, "utf8"));
      const name = state?.cookie_name;
      if (typeof name !== "string" || !COOKIE_NAME_PATTERN.test(name)) return null;
      const store = partitionSessionFor(paths.slug)?.cookies;
      if (!store || typeof store.get !== "function") return null;
      const cookies = await store.get({
        name,
        url: `http://neha-peer-${paths.slug}.localhost/`,
      });
      const cookie = Array.isArray(cookies)
        ? cookies.find((candidate) => candidate.name === name)
        : null;
      if (!cookie || typeof cookie.value !== "string" || !COOKIE_VALUE_PATTERN.test(cookie.value)) {
        return null;
      }
      return cookie.value;
    } catch {
      return null;
    }
  }

  /**
   * Reads one descriptor the bridge wrote atomically, refusing a link or a
   * file other accounts could read.
   * @param {string} file
   * @returns {BridgeDescriptor}
   */
  function readDescriptorFile(file) {
    const stats = fs.lstatSync(file);
    if (stats.isSymbolicLink() || !stats.isFile()) {
      throw new Error("the direct bridge descriptor is not a private file");
    }
    if (stats.size <= 0 || stats.size > PRIVATE_FILE_LIMIT) {
      throw new Error("the direct bridge descriptor is not a usable size");
    }
    if (process.platform !== "win32" && (stats.mode & 0o077) !== 0) {
      throw new Error("the direct bridge descriptor is readable by other accounts");
    }
    let body;
    try {
      body = JSON.parse(fs.readFileSync(file, "utf8"));
    } catch {
      throw new Error("the direct bridge descriptor is not JSON");
    }
    return parseDescriptor(body);
  }

  /** @param {any} child @param {NodeJS.Signals} signal */
  function signalChild(child, signal) {
    if (!child || child.exitCode !== null || child.signalCode !== null) return;
    if (typeof ctx.killTree === "function") {
      ctx.killTree(child, signal);
      return;
    }
    if (process.platform === "win32" && child.pid) {
      lib.spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
        stdio: "ignore",
        windowsHide: true,
      });
      return;
    }
    try {
      child.kill(signal);
    } catch {}
  }

  /** @param {any} child */
  async function stopChild(child) {
    if (!child || child.pid === undefined || child.exitCode !== null || child.signalCode !== null) {
      return;
    }
    const closed = new Promise((resolve) => child.once("close", resolve));
    signalChild(child, "SIGTERM");
    /** @type {ReturnType<typeof setTimeout> | undefined} */
    let timer;
    const stopped = await Promise.race([
      closed.then(() => true),
      new Promise((resolve) => {
        timer = setTimeout(
          () => resolve(false),
          timeoutFor("DIRECT_STOP_TIMEOUT_MS", STOP_TIMEOUT_MS),
        );
      }),
    ]);
    if (timer !== undefined) clearTimeout(timer);
    if (stopped) return;
    ctx.log("the direct bridge did not stop in time; killing it");
    signalChild(child, "SIGKILL");
    await Promise.race([closed, new Promise((resolve) => setTimeout(resolve, 1_000))]);
  }

  /**
   * Spawns one bridge child and resolves once its descriptor appears.
   *
   * The code, when present, has already been written to a private file; only
   * paths ride on argv. stdout and stderr are drained, never echoed.
   *
   * @param {{ args: string[], descriptorFile: string, timeoutMs: number, sessionFile?: string | null }} options
   * @returns {Promise<{ child: any, descriptor: BridgeDescriptor }>}
   */
  function spawnBridgeChild({ args, descriptorFile, timeoutMs, sessionFile = null }) {
    return new Promise((resolve, reject) => {
      const binary = ctx.binaryPath();
      if (!fs.existsSync(binary)) {
        reject(new Error(`the Neha binary was not found at ${binary}`));
        return;
      }
      let child;
      try {
        const invocation = cliInvocation(binary, args);
        child = spawn(invocation.command, invocation.args, {
          env: {
            ...bridgeEnv(ctx, process.env),
            ...invocation.env,
            ...(sessionFile === null ? {} : { NEHA_DIRECT_SESSION_FILE: sessionFile }),
          },
          stdio: ["ignore", "pipe", "pipe"],
          windowsHide: true,
        });
      } catch {
        reject(new Error("the direct bridge could not start"));
        return;
      }
      children.add(child);
      let stderrText = "";
      child.stdout?.on?.("data", () => {});
      child.stderr?.on?.("data", (/** @type {Buffer | string} */ chunk) => {
        stderrText = (stderrText + String(chunk)).slice(-8_192);
      });
      let settled = false;
      /** @type {ReturnType<typeof setInterval> | undefined} */
      let poll;
      /** @type {ReturnType<typeof setTimeout> | undefined} */
      let timer;
      /** @type {unknown} */
      let lastError = null;
      const cleanup = () => {
        if (poll !== undefined) clearInterval(poll);
        if (timer !== undefined) clearTimeout(timer);
        child.removeListener?.("error", onError);
        child.removeListener?.("exit", onExit);
        child.removeListener?.("close", onClose);
      };
      /** @param {unknown} error */
      const fail = (error) => {
        if (settled) return;
        settled = true;
        cleanup();
        reject(error);
        if (typeof child.removeAllListeners === "function") {
          // Drop the stream listeners and any pending wait before killing.
        }
        void stopChild(child).finally(() => {
          children.delete(child);
        });
      };
      const onError = (/** @type {unknown} */ error) => {
        fail(
          new Error(
            `the direct bridge could not start: ${messageOf(error)}`.replace(/: Error: /, ": "),
          ),
        );
      };
      const onExit = (/** @type {number | null} */ code, /** @type {string | null} */ signal) => {
        const detail = safeBridgeDetail(stderrText);
        fail(
          new Error(
            detail !== ""
              ? `the direct bridge exited before it was ready: ${detail}`
              : `the direct bridge exited before it was ready (${code ?? signal})`,
          ),
        );
      };
      const onClose = (/** @type {number | null} */ code, /** @type {string | null} */ signal) => {
        onExit(code, signal);
      };
      const tryRead = () => {
        let descriptor;
        try {
          if (!fs.existsSync(descriptorFile)) return false;
          descriptor = readDescriptorFile(descriptorFile);
        } catch (error) {
          lastError = error;
          return false;
        }
        if (settled) return true;
        settled = true;
        cleanup();
        resolve({ child, descriptor });
        return true;
      };
      child.once("error", onError);
      child.once("exit", onExit);
      child.once("close", onClose);
      poll = setInterval(
        () => {
          tryRead();
        },
        timeoutFor("DIRECT_DESCRIPTOR_POLL_MS", DESCRIPTOR_POLL_MS),
      );
      timer = setTimeout(() => {
        fail(
          lastError instanceof Error
            ? new Error(`the direct bridge descriptor is invalid: ${lastError.message}`)
            : new Error("the direct bridge did not answer in time"),
        );
      }, timeoutMs);
      if (tryRead()) return;
    });
  }

  /**
   * Sets the bridge capabilities on the exact bridge origin: the gate cookie
   * every request needs, and on first pairing the Host session cookie. A
   * restart keeps the persisted session cookie and only refreshes the gate.
   * @param {BridgeDescriptor} descriptor
   */
  async function applyCookies(descriptor) {
    const store = partitionSessionFor(descriptor.slug)?.cookies;
    if (!store || typeof store.set !== "function") {
      throw new Error("the desktop cookie store is unavailable");
    }
    const base = `${descriptor.origin}/`;
    await store.set({
      url: base,
      name: GATE_COOKIE_NAME,
      value: descriptor.gate,
      path: "/",
      httpOnly: true,
      secure: false,
      sameSite: "strict",
    });
    if (descriptor.token === null) return;
    await store.set({
      url: base,
      name: descriptor.cookieName,
      value: descriptor.token,
      path: "/",
      httpOnly: true,
      secure: false,
      sameSite: "strict",
      // The Host Session cookie the Space sets has a 400-day Max-Age; keeping
      // the same lifetime here lets the isolated partition restore the signed-in
      // session when the bridge restarts after an app relaunch.
      expirationDate: Math.floor(Date.now() / 1000) + 400 * 24 * 60 * 60,
    });
  }

  /**
   * Keeps the shell's own placement and file of a direct Space.
   * @param {BridgeDescriptor} descriptor
   * @param {string} stateFile
   */
  function directMetadata(descriptor, stateFile) {
    /** @type {Record<string, any>} */
    const direct = {
      version: 1,
      peerOrigin: descriptor.peerOrigin,
      stateFile,
      cookieName: descriptor.cookieName,
    };
    if (descriptor.space.id) direct.spaceId = descriptor.space.id;
    if (descriptor.space.address) direct.spaceAddress = descriptor.space.address;
    if (descriptor.space.name) direct.spaceName = descriptor.space.name;
    return direct;
  }

  /**
   * Records the unexpected end of one bridge and marks its Space offline.
   * @param {BridgeHandle} handle
   */
  function attachCloseHandler(handle) {
    const finished = () => {
      children.delete(handle.child);
      if (bridges.get(handle.key) === handle) bridges.delete(handle.key);
      if (handle.stopping || ctx.quitting) return;
      handle.stopping = true;
      ctx.log("the direct bridge closed unexpectedly");
      const entry = ctx.spaces?.get(handle.key);
      if (entry) ctx.setOnline?.(entry, false);
    };
    if (handle.child.exitCode !== null || handle.child.signalCode !== null) {
      finished();
      return;
    }
    handle.child.once("close", finished);
  }

  /** @param {BridgeHandle} handle @param {{ removeState?: boolean }} [options] */
  async function stopBridgeHandle(handle, { removeState = false } = {}) {
    handle.stopping = true;
    if (bridges.get(handle.key) === handle) bridges.delete(handle.key);
    await stopChild(handle.child);
    children.delete(handle.child);
    removePrivateFile(handle.descriptorFile);
    if (removeState) {
      removePrivateFile(handle.stateFile);
      removePrivateFile(path.join(path.dirname(handle.stateFile), `${handle.slug}.session`));
    }
  }

  /** @param {string} key */
  function savedDirect(key) {
    if (!ctx.model || !Array.isArray(ctx.model.remotes)) return null;
    const remote = ctx.model.remotes.find(
      (/** @type {{ url: string }} */ entry) => selection.originKey(entry.url) === key,
    );
    if (!remote || !remote.direct) return null;
    return remote.direct;
  }

  /**
   * Reads the saved pairing's state path, refusing anything outside the
   * shell's own direct directory or whose name does not name its Space.
   * @param {{ stateFile: string, peerOrigin: string }} direct
   * @returns {{ slug: string, dir: string, stateFile: string, descriptorFile: string, sessionFile: string }}
   */
  function statePaths(direct) {
    const dir = directDirectory();
    const stateFile = path.resolve(direct.stateFile);
    if (!stateFile.startsWith(dir + path.sep)) {
      throw new Error("the saved direct Space pairing is outside this app's profile");
    }
    const match = STATE_FILE_PATTERN.exec(path.basename(stateFile));
    if (match === null) {
      throw new Error("the saved direct Space pairing has an unusable name");
    }
    const slug = match[1];
    if (direct.peerOrigin !== `https://${slug}.p2p.neha.invalid`) {
      throw new Error("the saved direct Space pairing does not match its Space");
    }
    return {
      slug,
      dir,
      stateFile,
      descriptorFile: path.join(dir, `${slug}.descriptor.json`),
      sessionFile: path.join(dir, `${slug}.session`),
    };
  }

  /**
   * Restarts the bridge for one saved direct Space, returning the fresh
   * loopback origin the view should load. The saved canonical origin stays
   * the Space's identity across port changes.
   * @param {string} key
   * @param {{ stateFile: string, peerOrigin: string }} direct
   * @returns {Promise<{ key: string, url: string }>}
   */
  async function startSavedBridge(key, direct) {
    if (ctx.quitting) throw new Error("Neha is quitting");
    const paths = statePaths(direct);
    if (!fs.existsSync(paths.stateFile)) {
      throw new Error(
        "the saved direct pairing is missing; add the Space again with a new connect code",
      );
    }
    removePrivateFile(paths.descriptorFile);
    const sessionToken = await sessionTokenForBridge(paths);
    if (sessionToken !== null) writeSessionFile(paths.sessionFile, sessionToken);
    else removePrivateFile(paths.sessionFile);
    let started;
    try {
      started = await spawnBridgeChild({
        args: [
          "bridge",
          "--state-file",
          paths.stateFile,
          "--descriptor-file",
          paths.descriptorFile,
        ],
        descriptorFile: paths.descriptorFile,
        timeoutMs: timeoutFor("DIRECT_BRIDGE_TIMEOUT_MS", START_TIMEOUT_MS),
        sessionFile: sessionToken === null ? null : paths.sessionFile,
      });
    } catch (error) {
      removePrivateFile(paths.descriptorFile);
      throw error;
    }
    const { child, descriptor } = started;
    if (descriptor.slug !== paths.slug || descriptor.peerOrigin !== direct.peerOrigin) {
      await stopChild(child);
      children.delete(child);
      removePrivateFile(paths.descriptorFile);
      throw new Error("the direct bridge names another Space");
    }
    /** @type {BridgeHandle} */
    const handle = {
      key,
      slug: descriptor.slug,
      child,
      descriptor,
      url: descriptor.url,
      origin: descriptor.origin,
      stateFile: paths.stateFile,
      descriptorFile: paths.descriptorFile,
      tokenSet: false,
      stopping: false,
    };
    try {
      await applyCookies(descriptor);
    } catch (error) {
      await stopBridgeHandle(handle);
      throw error;
    }
    handle.tokenSet = true;
    const previous = bridges.get(key);
    if (previous) await stopBridgeHandle(previous);
    bridges.set(key, handle);
    attachCloseHandler(handle);
    return { key, url: descriptor.url };
  }

  /**
   * Ensures the bridge for one saved direct Space is running and its cookies
   * are set. Returns null for a Space that is not direct.
   * @param {string} key
   */
  async function ensureDirectSpace(key) {
    const direct = savedDirect(key);
    if (direct === null || direct === undefined) return null;
    const running = bridges.get(key);
    if (
      running &&
      !running.stopping &&
      running.child.exitCode === null &&
      running.child.signalCode === null
    ) {
      return { key, url: running.url };
    }
    if (running) {
      running.stopping = true;
      bridges.delete(key);
      children.delete(running.child);
    }
    const pending = pendingStarts.get(key);
    if (pending) return pending;
    const task = startSavedBridge(key, direct).finally(() => {
      if (pendingStarts.get(key) === task) pendingStarts.delete(key);
    });
    pendingStarts.set(key, task);
    return task;
  }

  /**
   * Pairs this computer with one direct connect code, starts its bridge, saves
   * the Space, and opens it.
   *
   * The connect code reaches the child only through a private file and is
   * deleted as soon as the pairing finishes, on success or failure. The
   * descriptor's token reaches the cookie store, never argv or the log.
   * @param {unknown} input
   * @param {(() => boolean) | null} [stillWanted]
   * @returns {Promise<{ ok: boolean, key?: string, url?: string }>}
   */
  async function pairDirectSpace(input, stillWanted = null) {
    if (ctx.quitting) throw new Error("Neha is quitting");
    const classified = selection.classifySpaceInput(input);
    if (classified === null || classified.kind !== "direct") {
      throw new Error("paste a direct connect code or a link that carries #p2p=");
    }
    if (pairTask !== null) {
      throw new Error("a direct pairing is already in progress");
    }
    const task = pairOnce(classified.code, stillWanted);
    const settled = task.then(
      () => {
        if (pairTask === settled) pairTask = null;
      },
      () => {
        if (pairTask === settled) pairTask = null;
      },
    );
    pairTask = settled;
    return task;
  }

  /** @param {string} code @param {(() => boolean) | null} stillWanted */
  async function pairOnce(code, stillWanted) {
    const dir = directDirectory();
    const prefix = `pair-${process.pid}-${randomBytes(8).toString("hex")}`;
    const codeFile = path.join(dir, `${prefix}.code`);
    const stagingState = path.join(dir, `${prefix}.state.json`);
    const stagingDescriptor = path.join(dir, `${prefix}.descriptor.json`);
    let child = null;
    /** @type {BridgeDescriptor | null} */
    let descriptor = null;
    try {
      writePrivateFile(codeFile, `${code}\n`);
      const started = await spawnBridgeChild({
        args: [
          "bridge",
          "--connect-code-file",
          codeFile,
          "--state-file",
          stagingState,
          "--descriptor-file",
          stagingDescriptor,
          "--device-name",
          "Neha Desktop",
        ],
        descriptorFile: stagingDescriptor,
        timeoutMs: timeoutFor("DIRECT_BRIDGE_TIMEOUT_MS", PAIR_TIMEOUT_MS),
      });
      child = started.child;
      descriptor = started.descriptor;
      // The one-time code has been spent; never leave it on disk.
      removePrivateFile(codeFile);
      if (stillWanted !== null && !stillWanted()) {
        await stopChild(child);
        children.delete(child);
        removePrivateFile(stagingState);
        removePrivateFile(stagingDescriptor);
        return { ok: false };
      }
      const finalState = path.join(dir, `${descriptor.slug}.state.json`);
      const finalDescriptor = path.join(dir, `${descriptor.slug}.descriptor.json`);
      const previous = bridges.get(descriptor.peerOrigin);
      if (previous) await stopBridgeHandle(previous);
      fs.renameSync(stagingState, finalState);
      removePrivateFile(stagingDescriptor);
      removePrivateFile(finalDescriptor);
      /** @type {BridgeHandle} */
      const handle = {
        key: descriptor.peerOrigin,
        slug: descriptor.slug,
        child,
        descriptor,
        url: descriptor.url,
        origin: descriptor.origin,
        stateFile: finalState,
        descriptorFile: finalDescriptor,
        tokenSet: false,
        stopping: false,
      };
      try {
        await applyCookies(descriptor);
      } catch (error) {
        await stopBridgeHandle(handle, { removeState: true });
        throw error;
      }
      handle.tokenSet = true;
      bridges.set(handle.key, handle);
      attachCloseHandler(handle);
      const sessionFile = path.join(dir, `${descriptor.slug}.session`);
      if (typeof descriptor.token === "string" && descriptor.token !== "") {
        writeSessionFile(sessionFile, descriptor.token);
      }
      let name = descriptor.space.name;
      if (!name && typeof descriptor.account?.display_name === "string") {
        name = descriptor.account.display_name;
      }
      try {
        ctx.writeModel(
          selection.withRemote(ctx.model, `${descriptor.peerOrigin}/`, {
            direct: directMetadata(descriptor, finalState),
            ...(name ? { name } : {}),
          }),
        );
      } catch (error) {
        await stopBridgeHandle(handle, { removeState: true });
        throw error;
      }
      await ctx.showSpace(descriptor.peerOrigin);
      return { ok: true, key: descriptor.peerOrigin, url: descriptor.url };
    } catch (error) {
      if (child !== null && !bridges.has(descriptor?.peerOrigin ?? "")) {
        children.delete(child);
        await stopChild(child);
      }
      removePrivateFile(codeFile);
      removePrivateFile(stagingState);
      removePrivateFile(stagingDescriptor);
      throw error;
    }
  }

  /**
   * Stops one direct Space's bridge and clears its bridge cookies and pairing
   * files. Used when the User removes the Space from this app.
   * @param {string} key
   */
  async function removeDirectSpace(key) {
    const direct = savedDirect(key);
    const handle = bridges.get(key);
    let slug = handle?.slug ?? null;
    /** @type {{ slug: string, dir: string, stateFile: string, descriptorFile: string, sessionFile: string } | null} */
    let paths = null;
    if (direct && typeof direct.stateFile === "string") {
      try {
        paths = statePaths(direct);
        slug ??= paths.slug;
      } catch {
        // A hand-edited or moved pairing never lets remove touch another file.
      }
    }
    if (slug === null && typeof direct?.peerOrigin === "string") {
      const match = /^https:\/\/([a-z0-9]+)\.p2p\.neha\.invalid$/.exec(direct.peerOrigin);
      if (match) slug = match[1];
    }
    if (handle) {
      await stopBridgeHandle(handle, { removeState: true });
    } else if (paths !== null) {
      removePrivateFile(paths.stateFile);
      removePrivateFile(paths.descriptorFile);
      removePrivateFile(paths.sessionFile);
    }
    const base = slug !== null ? `http://neha-peer-${slug}.localhost/` : null;
    const store = slug !== null ? partitionSessionFor(slug)?.cookies : null;
    if (base !== null && store && typeof store.remove === "function") {
      const names = new Set([GATE_COOKIE_NAME]);
      if (handle?.descriptor.cookieName) names.add(handle.descriptor.cookieName);
      if (typeof direct?.cookieName === "string" && COOKIE_NAME_PATTERN.test(direct.cookieName)) {
        names.add(direct.cookieName);
      }
      for (const name of names) {
        try {
          await store.remove(base, name);
        } catch {
          // A cookie the browser already dropped is not a removal failure.
        }
      }
      try {
        // The partition belongs to this one Space; dropping its storage also
        // clears any page-set cookie or local data the bridge did not name.
        await partitionSessionFor(/** @type {string} */ (slug))?.clearStorageData?.();
      } catch {
        // Named removals above already dropped the bridge capabilities.
      }
    }
    ctx.spaceMonitor?.forget?.(key);
    return { ok: true };
  }

  /**
   * Stops every direct bridge and waits for the children, used on quit and
   * update. Children are signalled synchronously so an app that exits right
   * after the call still never leaves one behind.
   */
  function stopAllDirectBridges() {
    const handles = [...bridges.values()];
    bridges.clear();
    for (const handle of handles) handle.stopping = true;
    const childrenSnapshot = [...children];
    for (const child of childrenSnapshot) signalChild(child, "SIGTERM");
    const waits = handles.map((handle) => stopBridgeHandle(handle));
    for (const child of childrenSnapshot) {
      if (handles.some((handle) => handle.child === child)) continue;
      waits.push(
        new Promise((resolve) => {
          if (child.exitCode !== null || child.signalCode !== null) {
            resolve(undefined);
            return;
          }
          const closed = new Promise((done) => child.once("close", done));
          /** @type {ReturnType<typeof setTimeout> | undefined} */
          let timer;
          const killTimer = setTimeout(
            () => {
              signalChild(child, "SIGKILL");
              timer = setTimeout(() => {
                children.delete(child);
                resolve(undefined);
              }, 1_000);
            },
            timeoutFor("DIRECT_STOP_TIMEOUT_MS", STOP_TIMEOUT_MS),
          );
          void closed.finally(() => {
            clearTimeout(killTimer);
            if (timer !== undefined) clearTimeout(timer);
            children.delete(child);
            resolve(undefined);
          });
        }),
      );
    }
    return Promise.allSettled(waits).then(() => undefined);
  }

  return {
    directBridgeEnv: () => bridgeEnv(ctx, process.env),
    directSessionFor,
    ensureDirectSpace,
    hasDirectBridges: () => bridges.size > 0 || children.size > 0,
    pairDirectSpace,
    removeDirectSpace,
    stopAllDirectBridges,
  };
}

module.exports = Object.assign(createDirect, {
  DESCRIPTOR_POLL_MS,
  PAIR_TIMEOUT_MS,
  START_TIMEOUT_MS,
  STOP_TIMEOUT_MS,
  bridgeEnv,
  parseCookieHeader,
  parseDescriptor,
  safeBridgeDetail,
});
