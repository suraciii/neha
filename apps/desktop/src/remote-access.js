// Reaching a Remote Access proxy from the trusted main process.
//
// "Test connection" asks the public HTTPS origin a phone would use whether it
// reaches this Space: a 2xx `ok` from `/healthz` proves the proxy terminates
// TLS, passes the original Host, and forwards to the loopback listener. Each
// other failure is classified into one sentence a technical User can act on.
// The probe never runs in a Space page: only the trusted IPC handler calls it.

const selection = require("./selection");
const { CHANNELS } = require("./ipc-channels");
const { messages: desktopMessages } = require("./i18n");
const { keepsRunningOnClose } = require("./lifecycle");
const { relayBlocksPhonePairing } = require("./menu");
const { createSleepBlocker } = require("./power");

/** How long one probe may take before it reports a timeout. */
const HEALTHZ_TIMEOUT_MS = 5_000;
/** The most body bytes a healthy answer may carry. */
const MAX_HEALTH_BODY_BYTES = 16;

/** Error codes Node reports when the certificate could not be verified. */
const TLS_ERROR_CODES = new Set([
  "CERT_HAS_EXPIRED",
  "CERT_NOT_YET_VALID",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "ERR_TLS_CERT_ALTNAME_INVALID",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
]);

/**
 * Every message and code in an error's cause chain, so undici's wrapping loses nothing.
 * @param {unknown} error
 */
function errorChainText(error) {
  const parts = [];
  /** @type {any} */
  let current = error;
  for (let depth = 0; current && depth < 6; depth += 1) {
    if (current.code) parts.push(String(current.code));
    if (current.message) parts.push(String(current.message));
    current = current.cause;
  }
  return parts.join(" ");
}

/**
 * The reason one failed probe gets, from the error alone.
 *
 * @param {unknown} error
 * @returns {"tls" | "timeout" | "unreachable"}
 */
function probeFailureReason(error) {
  const failure = /** @type {any} */ (error);
  const name = failure?.name;
  if (name === "TimeoutError" || name === "AbortError") return "timeout";
  const text = errorChainText(error);
  if (/UND_ERR_CONNECT_TIMEOUT|ETIMEDOUT|timed out|timeout/i.test(text)) return "timeout";
  if (
    /certificate|self[- ]signed|altname|CERT_|DEPTH_ZERO|UNABLE_TO_VERIFY|SSL|TLS/i.test(text) ||
    [...TLS_ERROR_CODES].some((code) => text.includes(code))
  ) {
    return "tls";
  }
  return "unreachable";
}

/**
 * The answer one `/healthz` response deserves.
 *
 * Only a 2xx with exactly the Space's own `ok` body proves the proxy is
 * right. A redirect, 403, or 404 is what a proxy that does not pass the
 * original Host answers: the request reached something, but not this Space.
 *
 * @param {number} status
 * @param {string} body
 * @param {number} latencyMs
 * @returns {{ ok: true, latencyMs: number } | { ok: false, reason: "host" | "unreachable" }}
 */
function probeResponse(status, body, latencyMs) {
  if (status >= 200 && status < 300 && String(body) === "ok") {
    return { ok: true, latencyMs: Math.max(0, Math.round(latencyMs)) };
  }
  if (isHostStatus(status)) return { ok: false, reason: "host" };
  return { ok: false, reason: "unreachable" };
}

/**
 * Whether a status means the proxy answered instead of the Space.
 *
 * A redirect is the proxy rewriting the request to another host, and 403/404
 * is what a proxy without the original Host answers; neither is the Space.
 *
 * @param {number} status
 */
function isHostStatus(status) {
  return (status >= 300 && status < 400) || status === 403 || status === 404;
}

/**
 * Reads at most {@link MAX_HEALTH_BODY_BYTES} of a healthy answer.
 *
 * A body that grows past the limit is cancelled at once: the probe must never
 * buffer an error page or a proxy's HTML. Returns `null` for a missing or
 * oversized body; a read error is rethrown so its timeout or TLS class is kept.
 *
 * @param {Response} response
 * @returns {Promise<string | null>}
 */
async function readHealthBody(response) {
  const stream = response.body;
  if (!stream || typeof stream.getReader !== "function") return null;
  // A declared length past the limit proves the body is too large before a
  // single byte is read.
  const declared = Number(response.headers?.get?.("content-length") ?? "0");
  if (Number.isFinite(declared) && declared > MAX_HEALTH_BODY_BYTES) {
    try {
      await stream.cancel();
    } catch {}
    return null;
  }
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  let text = "";
  let bytes = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      bytes += value.byteLength;
      if (bytes > MAX_HEALTH_BODY_BYTES) {
        await reader.cancel().catch(() => {});
        return null;
      }
      text += decoder.decode(value, { stream: true });
    }
    return text + decoder.decode();
  } catch (error) {
    try {
      await reader.cancel();
    } catch {}
    throw error;
  }
}

/**
 * Probes `<origin>/healthz` with one bounded, manual-redirect request.
 *
 * @param {unknown} origin
 * @param {{ fetch?: typeof fetch, timeoutMs?: number, signal?: AbortSignal }} [options]
 * @returns {Promise<{ ok: true, latencyMs: number } | { ok: false, reason: "invalid" | "tls" | "host" | "timeout" | "unreachable" }>}
 */
async function probeRemoteAccess(origin, options = {}) {
  let canonical;
  try {
    canonical = selection.normalizeExternalOrigin(origin);
  } catch {
    return { ok: false, reason: "invalid" };
  }
  const fetchImpl = options.fetch ?? globalThis.fetch;
  const timeoutMs = options.timeoutMs ?? HEALTHZ_TIMEOUT_MS;
  const signal = options.signal ?? globalThis.AbortSignal.timeout(timeoutMs);
  const started = Date.now();
  let response;
  try {
    response = await fetchImpl(`${canonical}/healthz`, {
      redirect: "manual",
      headers: { accept: "text/plain" },
      signal,
    });
  } catch (error) {
    return { ok: false, reason: probeFailureReason(error) };
  }
  const status = response.status;
  if (status < 200 || status >= 300) {
    // The status alone decides this class; never read an error page.
    try {
      await response.body?.cancel();
    } catch {}
    return { ok: false, reason: isHostStatus(status) ? "host" : "unreachable" };
  }
  let body;
  try {
    body = await readHealthBody(response);
  } catch (error) {
    return { ok: false, reason: probeFailureReason(error) };
  }
  if (body === null) return { ok: false, reason: "unreachable" };
  return probeResponse(status, body, Date.now() - started);
}

/**
 * The Remote Access shell surface: relay token storage, settings, status, and
 * phone pairing.
 *
 * @typedef {import("./shell-context").ShellContext} ShellContext
 * @param {{ ctx: ShellContext, electron: Record<string, any>, lib: Record<string, any> }} deps
 */
function createRemoteAccessShell({ ctx, electron, lib }) {
  const { powerSaveBlocker } = electron;
  const { fs, path, randomBytes, process, AbortController, AbortSignal } = lib;
  ctx.sleepBlocker = createSleepBlocker({
    powerSaveBlocker,
    log: (message) => ctx.log?.(message),
  });

  /** @param {unknown} error */
  function errorCode(error) {
    return /** @type {{ code?: unknown }} */ (error)?.code;
  }

  // ------------------------------------------------------------- remote access ---

  /** The old token location outside the Space fence; migrated then removed. */
  function legacyRelayTokenFile() {
    return path.join(ctx.userDataDir(), "relay-token");
  }

  /**
   * The file holding the relay invite token, inside the NEHA_HOME fence.
   *
   * A page only ever learns whether one exists; the token itself never crosses
   * back to a renderer or a log.
   */
  function relayTokenFile() {
    return path.join(ctx.spaceHome(), "host", "relay-token");
  }

  /** The longest relay invite token; a longer value is refused unread. */
  const RELAY_TOKEN_MAX = 512;

  /** Reads one token file, trimmed; a missing, empty, or unreadable file is no token.
   * @param {string} file
   */
  function readRelayTokenFile(file) {
    try {
      const token = fs.readFileSync(file, "utf8").trim();
      return token === "" ? null : token;
    } catch {
      return null;
    }
  }

  /** Removes one file, logging only its error code; `true` when it is gone.
   * @param {string} file
   * @param {string} [message]
   */
  function removeFileQuietly(file, message) {
    try {
      fs.rmSync(file, { force: true });
      return true;
    } catch (error) {
      if (message) ctx.log(message, errorCode(error) || "I/O error");
      return false;
    }
  }

  /**
   * Writes the relay token atomically with owner-only permissions.
   *
   * The temporary file lives in the same directory as the target so the rename
   * replaces it in one step; a failed write removes the temporary file and
   * leaves any previous token untouched. The file and its directory are synced
   * so a crash cannot leave a visible empty token. The legacy file is never
   * touched here: callers remove it only after the new state is committed.
   * @param {string} token
   */
  function writeRelayToken(token) {
    const target = ctx.relayTokenFile();
    const dir = path.dirname(target);
    fs.mkdirSync(dir, { recursive: true });
    const temp = path.join(dir, `.relay-token-${process.pid}-${randomBytes(6).toString("hex")}`);
    let fd;
    try {
      fd = fs.openSync(temp, "wx", 0o600);
      fs.writeFileSync(fd, `${token}\n`, "utf8");
      fs.fsyncSync(fd);
      fs.closeSync(fd);
      fd = undefined;
      fs.chmodSync(temp, 0o600);
      fs.renameSync(temp, target);
    } catch (error) {
      if (fd !== undefined) {
        try {
          fs.closeSync(fd);
        } catch {}
      }
      try {
        fs.unlinkSync(temp);
      } catch {}
      throw error;
    }
    try {
      fs.chmodSync(target, 0o600);
    } catch {}
    if (process.platform !== "win32") {
      try {
        const directory = fs.openSync(dir, "r");
        try {
          fs.fsyncSync(directory);
        } finally {
          fs.closeSync(directory);
        }
      } catch {}
    }
  }

  /**
   * Resolves the saved relay token at the fenced path, migrating a legacy copy.
   *
   * Migration counts as complete only when the fenced copy exists and the old
   * userData copy is gone. A failed write or a failed removal of the old copy
   * reports no token and keeps the old file, so a half-migrated secret is never
   * used as the active token; every read retries the cleanup, so a fixed
   * permission converges on the next read, save, or start.
   *
   * @returns {{ token: string | null, problem: "missing" | "unreadable" | "unmigratable" | "legacy-unremovable" | null }}
   */
  function resolveRelayToken() {
    const target = ctx.relayTokenFile();
    const legacy = legacyRelayTokenFile();
    const legacyExists = fs.existsSync(legacy);
    if (fs.existsSync(target)) {
      // Read the fenced copy before touching the legacy one: a damaged or
      // momentarily unreadable target must not take the last usable copy with
      // it. Once the fenced token is readable, removing the old copy can no
      // longer lose the secret.
      const token = readRelayTokenFile(target);
      if (token === null) return { token: null, problem: "unreadable" };
      const parsed = parseRelayToken(token);
      if ("message" in parsed) return { token: null, problem: "unreadable" };
      if (
        legacyExists &&
        !removeFileQuietly(legacy, "the legacy relay invite token file could not be removed:")
      ) {
        return { token: null, problem: "legacy-unremovable" };
      }
      return { token: parsed.token, problem: null };
    }
    if (!legacyExists) return { token: null, problem: "missing" };
    const legacyToken = readRelayTokenFile(legacy);
    if (legacyToken === null) return { token: null, problem: "unreadable" };
    const parsed = parseRelayToken(legacyToken);
    if ("message" in parsed) return { token: null, problem: "unreadable" };
    try {
      writeRelayToken(parsed.token);
    } catch (error) {
      ctx.log(
        "the legacy relay invite token could not be migrated:",
        errorCode(error) || "I/O error",
      );
      return { token: null, problem: "unmigratable" };
    }
    if (!removeFileQuietly(legacy, "the legacy relay invite token file could not be removed:")) {
      return { token: null, problem: "legacy-unremovable" };
    }
    return { token: parsed.token, problem: null };
  }

  /** One sentence for a token state that blocked a start or left cleanup pending.
   * @param {unknown} problem
   */
  function relayTokenProblemMessage(problem) {
    if (problem === "unmigratable") {
      return "The saved relay invite token could not be migrated into the Space folder; check its file permissions and try again.";
    }
    if (problem === "legacy-unremovable") {
      return "The legacy relay invite token could not be removed from the old location; check its file permissions and try again.";
    }
    if (problem === "unreadable") {
      return "The saved relay invite token could not be read; enter it again in Remote Access settings.";
    }
    return "Relay Remote Access needs a saved relay invite token; enter it in Remote Access settings.";
  }

  /** Reads the saved relay token for existence or rollback, never logging it. */
  function savedRelayToken() {
    return resolveRelayToken().token;
  }

  /** Whether one usable relay invite token is saved on this computer. */
  function hasRelayToken() {
    return savedRelayToken() !== null;
  }

  /**
   * Makes sure one usable relay invite token is ready at the fenced path.
   *
   * A cold start can launch a saved relay Local Space before any Remote Access
   * view or save runs. The start asks for this preparation explicitly: it runs
   * the legacy migration and reports whether the relay child has a token file
   * to read, so a missing or unmigratable token fails the start clearly instead
   * of handing the CLI a path that does not exist.
   */
  function prepareRelayToken() {
    const { token, problem } = resolveRelayToken();
    return token === null
      ? { ok: false, message: relayTokenProblemMessage(problem) }
      : { ok: true };
  }

  /**
   * The visible warning for a save whose legacy token copy is still outside
   * the fence. A save reports it instead of claiming success; the next read or
   * retry removes the old copy once permissions allow.
   */
  function legacyTokenCleanupWarning() {
    const { problem } = resolveRelayToken();
    return problem === "legacy-unremovable" || problem === "unmigratable"
      ? relayTokenProblemMessage(problem)
      : null;
  }

  /**
   * Validates a write-only relay token from a trusted save.
   *
   * The token crosses into an HTTP header on the relay connection, so only
   * visible ASCII is accepted: non-ASCII bytes and control characters are
   * refused before trimming, and the trimmed value must be non-empty, contain
   * no spaces, and fit the length limit. The refusal never echoes the value.
   * @param {unknown} value
   */
  function parseRelayToken(value) {
    if (typeof value !== "string") {
      return { ok: false, message: "The relay invite token must be text." };
    }
    for (let index = 0; index < value.length; index += 1) {
      const code = value.charCodeAt(index);
      if (code < 0x20 || code > 0x7e) {
        return {
          ok: false,
          message:
            "The relay invite token must be one line of visible ASCII characters without control characters.",
        };
      }
    }
    const token = value.trim();
    if (token === "") {
      return { ok: false, message: "Enter the relay invite token." };
    }
    if (token.length > RELAY_TOKEN_MAX) {
      return {
        ok: false,
        message: `The relay invite token must be at most ${RELAY_TOKEN_MAX} characters.`,
      };
    }
    if (token.includes(" ")) {
      return { ok: false, message: "The relay invite token must not contain spaces." };
    }
    return { ok: true, token };
  }

  /** Removes both token copies; the fenced file goes last so a failure cannot resurrect it. */
  function removeRelayToken() {
    fs.rmSync(legacyRelayTokenFile(), { force: true });
    fs.rmSync(ctx.relayTokenFile(), { force: true });
  }

  /** The relay connection state reported by the Local Space child. */
  /** @type {string | null} */
  let relayStatus = null;
  /** @type {string | null} */
  let relayOrigin = null;
  /** @type {number | null} */
  let relayLatencyMs = null;
  /** The health probe's own state; only meaningful while connected. */
  /** @type {string | null} */
  let relayProbeStatus = null;
  /** @type {string | null} */
  let relayProbeReason = null;
  let relayProbeGeneration = 0;
  /** @type {AbortController | null} */
  let relayProbeAbort = null;

  /**
   * Records one relay state and tells the open trusted launcher, menu, and tray
   * when it changed.
   *
   * Every change aborts any in-flight probe and advances the probe generation so
   * a health check from an older connection can never write its latency or
   * failure into a newer state.
   * @param {string | null} status
   * @param {string | null} [origin]
   * @param {number | null} [latency]
   * @param {string | null} [probeStatus]
   * @param {string | null} [probeReason]
   */
  function setRelayState(
    status,
    origin = null,
    latency = null,
    probeStatus = null,
    probeReason = null,
  ) {
    if (relayProbeAbort) {
      const previous = relayProbeAbort;
      relayProbeAbort = null;
      previous.abort();
    }
    const changed =
      relayStatus !== status ||
      relayOrigin !== origin ||
      relayLatencyMs !== latency ||
      relayProbeStatus !== probeStatus ||
      relayProbeReason !== probeReason;
    relayStatus = status;
    relayOrigin = origin;
    relayLatencyMs = latency;
    relayProbeStatus = probeStatus;
    relayProbeReason = probeReason;
    relayProbeGeneration += 1;
    if (changed) {
      if (!ctx.quitting) ctx.installMenu?.();
      broadcastRemoteAccessChanged(ctx.remoteAccessView());
    }
  }

  /** The probe reason class the view may carry; `invalid` folds into unreachable.
   * @param {unknown} reason
   */
  function probeReasonClass(reason) {
    return reason === "tls" || reason === "host" || reason === "timeout" ? reason : "unreachable";
  }

  /**
   * Runs one 15-second `/healthz` reachability probe against the connected relay
   * origin, updating the launcher, menu, and tray when it settles.
   * @param {string} value
   */
  function probeConnectedRelay(value) {
    setRelayState("connected", value, null, "probing", null);
    const generation = relayProbeGeneration;
    const controller = typeof AbortController === "function" ? new AbortController() : null;
    relayProbeAbort = controller;
    /** @type {{ timeoutMs: number, fetch: any, signal?: AbortSignal }} */
    const probeOptions = { timeoutMs: 15_000, fetch: lib.fetch };
    if (controller) {
      const timeoutSignal =
        typeof AbortSignal?.timeout === "function" ? AbortSignal.timeout(15_000) : null;
      probeOptions.signal =
        timeoutSignal && typeof AbortSignal?.any === "function"
          ? AbortSignal.any([controller.signal, timeoutSignal])
          : controller.signal;
    }
    return probeRemoteAccess(value, probeOptions).then(
      (result) => {
        if (relayProbeAbort === controller) relayProbeAbort = null;
        if (generation !== relayProbeGeneration) return result;
        if (relayStatus !== "connected" || relayOrigin !== value) return result;
        if ("reason" in result) {
          const reason = probeReasonClass(result.reason);
          ctx.log(`the relay health probe failed: ${reason}`);
          setRelayState("connected", value, null, "failed", reason);
          return { ok: false, reason };
        }
        setRelayState("connected", value, result.latencyMs, "ok", null);
        return result;
      },
      () => {
        if (relayProbeAbort === controller) relayProbeAbort = null;
        if (generation !== relayProbeGeneration) return { ok: false, reason: "unreachable" };
        if (relayStatus !== "connected" || relayOrigin !== value) {
          return { ok: false, reason: "unreachable" };
        }
        ctx.log("the relay health probe failed: unreachable");
        setRelayState("connected", value, null, "failed", "unreachable");
        return { ok: false, reason: "unreachable" };
      },
    );
  }

  /**
   * Reports the Local Space child's relay connection to the trusted launcher.
   *
   * `connected` broadcasts immediately and warms Caddy's on-demand certificate
   * through the origin's `/healthz` and reports the probe's own live state; a
   * failed probe logs only its safe class. The token never reaches this state.
   */
  const relayReporter = {
    connecting() {
      setRelayState("connecting");
    },
    /** @param {unknown} origin */
    connected(origin) {
      const value = typeof origin === "string" ? origin : "";
      if (value === "") {
        setRelayState("connected", null, null, null, null);
        ctx.log("the relay connected without an external origin");
        return;
      }
      void probeConnectedRelay(value);
    },
    disconnected() {
      setRelayState("disconnected");
    },
    authFailed() {
      setRelayState("auth_failed");
    },
    reset() {
      setRelayState(null);
    },
  };
  ctx.relayReporter = relayReporter;

  /** What the native menu and tray read to label Remote Access. */
  function remoteAccessStatus() {
    const config = selection.remoteAccessConfig(ctx.model);
    const relayActive = config.enabled && config.mode === "relay" && Boolean(ctx.server);
    return {
      enabled: config.enabled,
      mode: config.mode,
      relayUrl: config.relayUrl,
      port: config.port,
      // Connect phone is a Local Space action; without a saved entry there is
      // no Space to open and the launcher is the place to start one.
      hasLocalSpace: Boolean(ctx.model.local),
      // The relay's live state lets the menu and tray disable a pairing action
      // that could only show a QR no phone can reach.
      relayStatus: relayActive ? relayStatus : null,
      relayProbeStatus: relayActive && relayStatus === "connected" ? relayProbeStatus : null,
    };
  }

  /** The saved Remote Access settings plus what the running shell knows. */
  function remoteAccessView() {
    const config = selection.remoteAccessConfig(ctx.model);
    const running = Boolean(ctx.server);
    const relayActive = config.enabled && config.mode === "relay" && running;
    return {
      ...config,
      localOrigin:
        typeof ctx.localOrigin === "string" && ctx.localOrigin !== "" ? ctx.localOrigin : null,
      running,
      // The UI explains the real behavior of closing the window, not the
      // preference alone: macOS and Windows keep running in the tray, while
      // Linux quits with the last window.
      quitOnClose: !keepsRunningOnClose({
        platform: process.platform,
        quitOnClose: ctx.model.quitOnClose,
        capture: Boolean(process.env.NEHA_DESKTOP_CAPTURE),
      }),
      hasRelayToken: hasRelayToken(),
      relayStatus: relayActive ? relayStatus : null,
      relayOrigin: relayActive && relayStatus === "connected" ? relayOrigin : null,
      relayLatencyMs: relayActive && relayStatus === "connected" ? relayLatencyMs : null,
      relayProbeStatus: relayActive && relayStatus === "connected" ? relayProbeStatus : null,
      relayProbeReason:
        relayActive && relayStatus === "connected" && relayProbeStatus === "failed"
          ? relayProbeReason
          : null,
    };
  }

  /** Tells an open trusted launcher that the Remote Access view changed.
   * @param {unknown} view
   */
  function broadcastRemoteAccessChanged(view) {
    const contents = ctx.launcherView?.webContents;
    if (!contents || contents.isDestroyed()) return;
    contents.send(CHANNELS.remoteAccessChanged, view);
  }

  /** Starts or stops the sleep blocker from the three rules it owns. */
  function updateSleepPrevention() {
    const config = selection.remoteAccessConfig(ctx.model);
    ctx.sleepBlocker.apply({
      remoteEnabled: config.enabled,
      preventSleep: config.preventSleep,
      spaceRunning: Boolean(ctx.server),
    });
  }

  /**
   * One Remote Access apply at a time.
   *
   * A launcher save and the menu's Turn off may overlap. Each waits for the
   * previous apply to finish, so the second one reacts to the settings the
   * first actually saved instead of a value it read before that write.
   */
  let remoteAccessTask = Promise.resolve();

  /**
   * @template T
   * @param {() => Promise<T>} operation
   * @returns {Promise<T>}
   */
  function queueRemoteAccess(operation) {
    const task = remoteAccessTask.then(operation, operation);
    remoteAccessTask = task.then(
      () => undefined,
      () => undefined,
    );
    return task;
  }

  /** Saves Remote Access settings the trusted launcher asked for.
   * @param {unknown} input
   */
  function setRemoteAccess(input) {
    return queueRemoteAccess(() => applyRemoteAccess(input));
  }

  /**
   * Saves and applies one Remote Access record.
   *
   * The settings are validated here, never in the page alone, and a change to a
   * running Local Space restarts it once so the fixed port and injected
   * environment or relay arguments take effect. A write-only invite token is
   * stored atomically before the restart that needs it; a token change alone
   * restarts a running relay Space. A relay address change never reuses the old
   * token: enabling requires a new token, and any other save drops the old one.
   * A refusal keeps the saved model and token untouched. A restart that fails
   * still keeps the settings and returns a warning, so the trusted page can
   * offer Try again instead of pretending the Space runs.
   * @param {unknown} input
   */
  async function applyRemoteAccess(input) {
    const previous = selection.remoteAccessConfig(ctx.model);
    const validated = selection.validateRemoteAccess(input, previous);
    if ("message" in validated) return { ok: false, message: validated.message };
    const next = validated.config;
    const source =
      typeof input === "object" && input !== null ? /** @type {Record<string, any>} */ (input) : {};
    const rawToken = source.relayToken;
    const clearRequested = source.clearRelayToken === true;
    if (clearRequested && rawToken !== undefined) {
      return {
        ok: false,
        message: "Choose either a new relay invite token or clearing the saved one, not both.",
      };
    }
    let token = null;
    if (rawToken !== undefined) {
      const parsed = parseRelayToken(rawToken);
      if ("message" in parsed) return { ok: false, message: parsed.message };
      token = parsed.token;
    }
    const relayUrlChanged = next.relayUrl !== previous.relayUrl;
    if (next.enabled && next.mode === "relay") {
      if (token === null && clearRequested) {
        return {
          ok: false,
          message: "An enabled relay needs an invite token; turn Remote Access off instead.",
        };
      }
      if (token === null && relayUrlChanged) {
        return {
          ok: false,
          message: "The relay address changed; enter the invite token for the new relay.",
        };
      }
      if (token === null) {
        const prepared = prepareRelayToken();
        if (!prepared.ok) return { ok: false, message: prepared.message };
      }
    }
    const sameConfig = selection.sameRemoteAccess(previous, next);
    const tokenChanged = token !== null;
    // A relay address change without a new token invalidates the old token:
    // the saved secret belongs to the previous relay and must never be reused.
    // A clear applies whether or not the config also changed.
    const tokenInvalidated = clearRequested || (relayUrlChanged && token === null);
    const same = sameConfig && !tokenChanged && !tokenInvalidated;
    const hasLocalSpace = Boolean(ctx.model.local);
    // Enabling Remote Access starts a stopped Local Space as part of the same
    // save: the first Save is the whole action. A running Space may also be
    // stopped because its last restart failed; then any save, including turning
    // Remote Access off, must start it again. Both are Local Space actions, so
    // neither happens without a saved Local Space entry.
    const needsStart =
      hasLocalSpace && !ctx.server && (next.enabled || Boolean(ctx.localSpaceNeedsStart));
    // Only a change the child fixes at launch restarts a running Space:
    // preventSleep and drafts saved while Remote Access is off do not. A new
    // relay token changes what the running relay child reads, so it restarts it.
    const restartNeeded =
      selection.needsSpaceRestart(previous, next) ||
      (tokenChanged && next.enabled && next.mode === "relay");
    if (same && !needsStart) {
      const cleanupWarning = legacyTokenCleanupWarning();
      if (
        next.enabled &&
        next.mode === "relay" &&
        ctx.server &&
        relayStatus === "connected" &&
        relayOrigin &&
        relayProbeStatus === "failed"
      ) {
        void probeConnectedRelay(relayOrigin);
      }
      ctx.updateSleepPrevention();
      const view = ctx.remoteAccessView();
      return cleanupWarning === null
        ? { ok: true, view }
        : { ok: true, view, warning: cleanupWarning };
    }
    // The token and the saved list are two files. Write the token first, but
    // restore it when the list write is refused so a failed save leaves both
    // the model and the token exactly as they were.
    // Capture the token currently at the fenced path for rollback. A legacy copy
    // is left untouched until the new token is committed, so a failed model
    // write never loses it.
    const previousToken = tokenChanged ? readRelayTokenFile(ctx.relayTokenFile()) : null;
    if (tokenChanged) {
      try {
        writeRelayToken(/** @type {string} */ (token));
      } catch (error) {
        ctx.log("the relay invite token could not be saved:", errorCode(error) || "I/O error");
        return { ok: false, message: "The relay invite token could not be saved." };
      }
    }
    try {
      ctx.writeModel(selection.withRemoteAccess(ctx.model, next));
    } catch (error) {
      if (tokenChanged) {
        try {
          if (previousToken === null) fs.rmSync(ctx.relayTokenFile(), { force: true });
          else writeRelayToken(previousToken);
        } catch (rollbackError) {
          ctx.log(
            "the relay invite token could not be restored:",
            errorCode(rollbackError) || "I/O error",
          );
        }
      }
      throw error;
    }
    let warning;
    if (tokenChanged) {
      // The new token owns the fenced path; any legacy copy is stale now. A
      // failed removal stays visible as a warning instead of silent success.
      warning = legacyTokenCleanupWarning() ?? undefined;
    }
    if (tokenInvalidated) {
      try {
        removeRelayToken();
      } catch (error) {
        ctx.log("the relay invite token could not be removed:", errorCode(error) || "I/O error");
        // Keep the saved settings and the still-present token consistent: put
        // the previous record back before reporting the refusal.
        try {
          ctx.writeModel(selection.withRemoteAccess(ctx.model, previous));
        } catch (rollbackError) {
          ctx.log(
            "the saved Remote Access settings could not be restored:",
            errorCode(rollbackError) || "I/O error",
          );
        }
        return {
          ok: false,
          message: fs.existsSync(legacyRelayTokenFile())
            ? "The legacy relay invite token could not be removed from the old location; check its file permissions and try again."
            : "The relay invite token could not be removed; check its file permissions and try again.",
        };
      }
    }
    ctx.log(
      next.enabled
        ? next.mode === "relay"
          ? `Remote Access is on via relay ${next.relayUrl}`
          : `Remote Access is on at 127.0.0.1:${next.port} for ${next.externalOrigin}`
        : "Remote Access is off",
    );
    try {
      if (needsStart) {
        await ctx.ensureLocalSpace();
        if (ctx.activeKey === selection.LOCAL_KEY && ctx.spaces.has(selection.LOCAL_KEY)) {
          // The retry reconciled the entry and left it offline; load the new
          // origin in place instead of leaving a blank or stale page on screen.
          await ctx.showSpace(selection.LOCAL_KEY);
        }
      } else if (restartNeeded) {
        await ctx.restartLocalSpace();
      }
    } catch (error) {
      const failure = /** @type {{ message?: string, portConflict?: boolean }} */ (error);
      ctx.log(
        "the Local Space did not start for Remote Access:",
        failure?.message || String(error),
      );
      const copy = desktopMessages(ctx.effectiveLocale());
      const startWarning =
        failure?.portConflict === true
          ? copy.portInUseWarning(next.port)
          : failure?.message || copy.startFailureDefault;
      warning =
        warning === undefined || warning === startWarning
          ? startWarning
          : `${startWarning} ${warning}`;
      // A taken port already showed its own, actionable dialog.
      if (failure?.portConflict !== true) ctx.showLocalStartFailure(error);
      if (ctx.activeKey === selection.LOCAL_KEY) {
        ctx.activeKey = null;
        await ctx.showLauncher();
      }
    }
    ctx.updateSleepPrevention();
    ctx.installMenu();
    const view = ctx.remoteAccessView();
    broadcastRemoteAccessChanged(view);
    return warning === undefined ? { ok: true, view } : { ok: true, view, warning };
  }

  /**
   * Probes the proxy origin or re-checks the connected relay origin from the
   * main process.
   *
   * With no origin in relay mode, this re-runs the 15-second reachability check
   * against the active relay origin and updates the launcher, menu, and tray.
   * Otherwise it probes the supplied proxy origin (or the saved proxy address
   * when omitted). The result carries a latency or one reason class, never the
   * configuration or the remote page's content.
   * @param {unknown} [origin]
   */
  async function testRemoteAccess(origin) {
    const config = selection.remoteAccessConfig(ctx.model);
    if (origin === undefined && config.enabled && config.mode === "relay") {
      if (!ctx.server || relayStatus !== "connected" || !relayOrigin) {
        return { ok: false, reason: "unreachable" };
      }
      return probeConnectedRelay(relayOrigin);
    }
    // No argument asks the shell to probe the saved address; an empty string is
    // the page's emptied field and must be refused instead of silently probing
    // the address the User erased.
    const target = origin === undefined ? config.externalOrigin : origin;
    const result = await probeRemoteAccess(target, { fetch: lib.fetch });
    if ("reason" in result) {
      ctx.log(`the Remote Access address could not be reached: ${result.reason}`);
    } else {
      ctx.log(`the Remote Access address answered in ${result.latencyMs} ms`);
    }
    return result;
  }

  /** The menu's one-click emergency stop; the running Space drops its fixed port. */
  function turnOffRemoteAccess() {
    return queueRemoteAccess(async () => {
      const config = selection.remoteAccessConfig(ctx.model);
      if (!config.enabled) return { ok: true, view: ctx.remoteAccessView() };
      return applyRemoteAccess({ ...config, enabled: false });
    });
  }

  /**
   * Opens the Connect phone dialog in the Local Space.
   *
   * A page that is already open and listening receives one event. A page that
   * is not open is loaded with the `#connect-phone` fragment on its first
   * navigation, which the web client reads at mount. A fresh Space's `/setup`
   * page keeps its own bootstrap token instead: setup comes first.
   *
   * Every refusal is reported as `{ ok: false, message }` so the trusted page
   * can explain it instead of assuming the dialog opened.
   */
  async function connectPhoneFromMenu() {
    if (!selection.remoteAccessConfig(ctx.model).enabled) {
      return { ok: false, message: "Remote Access is off." };
    }
    const status = remoteAccessStatus();
    if (relayBlocksPhonePairing(status)) {
      return {
        ok: false,
        message:
          status.relayProbeStatus === "failed"
            ? "Phones cannot reach this Space through the relay yet. Check Remote Access settings before pairing a phone."
            : "The relay is not connected. Check Remote Access settings before pairing a phone.",
      };
    }
    ctx.showMainWindow();
    // No Local Space entry means no Space this action may start; the launcher
    // is where the User chooses This computer first.
    if (!ctx.model.local) {
      try {
        await ctx.showLauncher();
      } catch (error) {
        return {
          ok: false,
          message:
            /** @type {{ message?: string }} */ (error)?.message || "the launcher could not open",
        };
      }
      return { ok: false, message: "Start This computer before connecting a phone." };
    }
    try {
      const entry = ctx.spaces.get(selection.LOCAL_KEY);
      const alreadyOpen =
        Boolean(entry) &&
        Boolean(ctx.liveView(entry.view)) &&
        entry.online !== false &&
        Boolean(ctx.server) &&
        Boolean(ctx.localUrl);
      if (alreadyOpen) {
        await ctx.showSpace(selection.LOCAL_KEY);
        const shown = ctx.spaces.get(selection.LOCAL_KEY);
        if (!shown || shown.view.webContents.isDestroyed()) {
          return { ok: false, message: "The Local Space page is not available." };
        }
        // The cached startup URL keeps `/setup#token` for the child's lifetime;
        // a client that finished setup shows `/` in the live view. Only a page
        // still on setup must not receive the dialog request.
        const liveUrl = shown.view.webContents.getURL?.() ?? "";
        if (!ctx.isSetupPath(liveUrl)) {
          shown.view.webContents.send(CHANNELS.spaceOpenPhoneConnect);
        }
        return { ok: true };
      }
      await ctx.showSpace(selection.LOCAL_KEY, null, false, { fragment: "connect-phone" });
      return { ok: true };
    } catch (error) {
      ctx.logLoadError("the Connect phone dialog could not open", selection.LOCAL_KEY, error);
      ctx.showLocalStartFailure(error);
      try {
        await ctx.showLauncher();
      } catch {}
      return {
        ok: false,
        message:
          /** @type {{ message?: string }} */ (error)?.message ||
          "The Connect phone dialog could not open.",
      };
    }
  }

  return {
    broadcastRemoteAccessChanged,
    connectPhoneFromMenu,
    hasRelayToken,
    parseRelayToken,
    prepareRelayToken,
    relayTokenFile,
    remoteAccessStatus,
    remoteAccessView,
    setRemoteAccess,
    testRemoteAccess,
    turnOffRemoteAccess,
    updateSleepPrevention,
    writeRelayToken,
  };
}

module.exports = {
  HEALTHZ_TIMEOUT_MS,
  MAX_HEALTH_BODY_BYTES,
  probeFailureReason,
  probeRemoteAccess,
  probeResponse,
  createRemoteAccessShell,
};
