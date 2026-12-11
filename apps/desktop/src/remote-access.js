// Reaching a Remote Access proxy from the trusted main process.
//
// "Test connection" asks the public HTTPS origin a phone would use whether it
// reaches this Space: a 2xx `ok` from `/healthz` proves the proxy terminates
// TLS, passes the original Host, and forwards to the loopback listener. Each
// other failure is classified into one sentence a technical User can act on.
// The probe never runs in a Space page: only the trusted IPC handler calls it.

const selection = require("./selection");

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

/** Every message and code in an error's cause chain, so undici's wrapping loses nothing. */
function errorChainText(error) {
  const parts = [];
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

module.exports = {
  HEALTHZ_TIMEOUT_MS,
  MAX_HEALTH_BODY_BYTES,
  probeFailureReason,
  probeRemoteAccess,
  probeResponse,
};
