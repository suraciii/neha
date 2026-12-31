// Shared archive, download, path-fence, manifest, and filesystem helpers for
// the managed office runtime (`office-runtime.js`) and managed office document
// engine (`office-engine.js`).

const { createHash } = require("node:crypto");
const { createWriteStream } = require("node:fs");
const fs = require("node:fs/promises");
const path = require("node:path");
const { pipeline } = require("node:stream/promises");
const { setTimeout: delay } = require("node:timers/promises");

/** @type {Record<string, string[]>} */
const SUPPORTED = {
  win32: ["x64", "arm64"],
  darwin: ["arm64", "x64"],
  linux: ["x64", "arm64"],
};

const PLATFORMS = [
  "win32-x64",
  "win32-arm64",
  "darwin-arm64",
  "darwin-x64",
  "linux-x64",
  "linux-arm64",
];

const SHA256 = /^[a-f0-9]{64}$/;
const MAX_RECEIPT = 64 * 1024;
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308]);
const MAX_REDIRECTS = 20;

/** @typedef {{ name?: string, message?: string, stderr?: unknown, code?: string | number, signal?: string, preserveStaging?: boolean }} OfficeErrorLike */

class DownloadError extends Error {}
class IntegrityError extends Error {}

/**
 * @param {unknown} value
 * @returns {value is Record<string, any>}
 */
function isObject(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

/**
 * @param {unknown} value
 * @param {string} label
 * @returns {URL}
 */
function parseHttpsUrl(value, label) {
  let url;
  try {
    url = new URL(/** @type {any} */ (value));
  } catch {
    throw new Error(`Invalid ${label}`);
  }
  if (typeof value !== "string" || url.protocol !== "https:" || url.username || url.password) {
    throw new Error(`Invalid ${label}`);
  }
  return url;
}

/**
 * @param {unknown} hostname
 */
function isLoopbackHost(hostname) {
  const host = String(hostname)
    .toLowerCase()
    .replace(/^\[|\]$/g, "");
  return host === "localhost" || host === "127.0.0.1" || host === "::1";
}

/**
 * Requires HTTPS for every manifest or mirror URL. Plain HTTP is accepted only
 * for an explicit loopback test hook (`allowInsecureHttp: true`).
 * @param {unknown} value
 * @param {{ allowInsecureHttp?: boolean, label?: string }} [options]
 */
function validateDownloadUrl(value, { allowInsecureHttp = false, label = "uv download" } = {}) {
  let url;
  try {
    url = new URL(/** @type {any} */ (value));
  } catch {
    throw new Error(`Invalid ${label} URL`);
  }
  if (url.username || url.password) throw new Error(`Invalid ${label} URL`);
  if (url.protocol === "https:") return url.href;
  if (allowInsecureHttp === true && url.protocol === "http:" && isLoopbackHost(url.hostname)) {
    return url.href;
  }
  throw new Error(`${label} requires an https:// URL`);
}

/**
 * @param {unknown} error
 */
function cleanError(error) {
  const failure = /** @type {OfficeErrorLike} */ (error);
  const message =
    failure && typeof failure.message === "string" ? failure.message.trim() : String(error);
  const oneLine = message.split(/\r?\n/)[0] || "unknown error";
  return oneLine.length > 300 ? `${oneLine.slice(0, 297)}...` : oneLine;
}

/**
 * Replaces `{key}` placeholders in a mirror template.
 * @param {unknown} template
 * @param {Record<string, unknown>} parts
 * @param {{ maxLength?: number, label?: string }} [options]
 */
function expandMirrorTemplate(template, parts, { maxLength, label = "mirror template" } = {}) {
  if (
    typeof template !== "string" ||
    (maxLength !== undefined && (template.length === 0 || template.length > maxLength))
  ) {
    throw new Error(`Invalid ${label}`);
  }
  let expanded = template;
  for (const [key, value] of Object.entries(parts)) {
    expanded = expanded.split(`{${key}}`).join(String(value));
  }
  return expanded;
}

/**
 * Expands an explicit mirror template, exact archive URL, or base directory URL.
 * @param {unknown} value
 * @param {{
 *   archive: string,
 *   parts: Record<string, unknown>,
 *   baseSuffix?: string,
 *   label: string,
 *   templateLabel?: string,
 *   templateTokens?: string[],
 *   rejectUnexpanded?: boolean,
 *   maxLength?: number,
 * }} options
 */
function expandMirrorValue(
  value,
  {
    archive,
    parts,
    baseSuffix = archive,
    label,
    templateLabel = `${label} template`,
    templateTokens,
    rejectUnexpanded = false,
    maxLength,
  },
) {
  if (
    typeof value !== "string" ||
    (maxLength !== undefined && (value.trim() === "" || value.length > maxLength))
  ) {
    throw new Error(`Invalid ${label} URL`);
  }
  const trimmed = value.trim();
  const isTemplate = templateTokens
    ? templateTokens.some((token) => trimmed.includes(`{${token}}`))
    : /[{}]/.test(trimmed);
  if (isTemplate) {
    const expanded = expandMirrorTemplate(trimmed, parts, { maxLength, label: templateLabel });
    if (rejectUnexpanded && /[{}]/.test(expanded)) {
      throw new Error(`Invalid ${templateLabel}`);
    }
    return expanded;
  }
  let url;
  try {
    url = new URL(trimmed);
  } catch {
    throw new Error(`Invalid ${label} URL`);
  }
  if (url.pathname.endsWith(`/${archive}`)) return url.href;
  return `${trimmed.replace(/\/+$/, "")}/${baseSuffix}`;
}

/**
 * Checks the common manifest envelope (`schemaVersion === 1`) before delegating
 * schema-specific validation.
 * @template T
 * @param {unknown} manifest
 * @param {{ label: string, validate: (manifest: Record<string, any>) => T }} options
 * @returns {T}
 */
function validateManifest(manifest, { label, validate }) {
  if (!isObject(manifest) || manifest.schemaVersion !== 1) {
    throw new Error(`Invalid ${label} manifest`);
  }
  return validate(manifest);
}

/**
 * Checks that a manifest's `artifacts` table covers the exact supported platform set.
 * @param {unknown} artifacts
 * @param {string} label
 */
function validateManifestPlatforms(artifacts, label) {
  if (!isObject(artifacts)) throw new Error(`Invalid ${label} manifest artifacts`);
  const keys = Object.keys(artifacts).sort();
  if (
    keys.length !== PLATFORMS.length ||
    keys.some((key, index) => key !== [...PLATFORMS].sort()[index])
  ) {
    throw new Error(`Invalid ${label} manifest platforms`);
  }
}

/**
 * Decodes a Buffer, Uint8Array, JSON string, or parsed object and validates it.
 * @template T
 * @param {unknown} input
 * @param {(value: unknown) => T} validate
 * @param {string} label
 * @returns {T}
 */
function parseManifest(input, validate, label) {
  /** @type {any} */
  let value = input;
  if (Buffer.isBuffer(input) || input instanceof Uint8Array) {
    value = Buffer.from(input).toString("utf8");
  }
  if (typeof value === "string") {
    try {
      value = JSON.parse(value);
    } catch {
      throw new Error(`Invalid ${label} manifest JSON`);
    }
  }
  return validate(value);
}

/**
 * @param {string} target
 */
async function pathKind(target) {
  try {
    return await fs.lstat(target);
  } catch (error) {
    if (/** @type {OfficeErrorLike} */ (error)?.code === "ENOENT") return null;
    throw error;
  }
}

/**
 * @param {string} parent
 * @param {string} child
 */
function pathWithin(parent, child) {
  const relative = path.relative(path.resolve(parent), path.resolve(child));
  return (
    relative === "" ||
    (relative !== ".." && !relative.startsWith(`..${path.sep}`) && !path.isAbsolute(relative))
  );
}

/**
 * The directories managed office installs must never overlap: Neha's hidden stores.
 * @param {NodeJS.ProcessEnv} env
 * @param {string} platform
 * @param {string} home
 */
function protectedRuntimeRoots(env, platform, home) {
  /** @type {string[]} */
  const roots = [];
  for (const key of ["NEHA_HOME", "NEHA_COMPUTER_HOME", "NEHA_DESKTOP_HOME"]) {
    if (typeof env[key] === "string" && env[key].trim() !== "") {
      roots.push(path.resolve(/** @type {string} */ (env[key])));
    }
  }
  if (platform === "win32") {
    for (const appName of ["Neha", "Neha Dev"]) {
      if (typeof env.LOCALAPPDATA === "string" && env.LOCALAPPDATA.trim() !== "") {
        roots.push(path.join(path.resolve(env.LOCALAPPDATA), appName));
      }
      if (typeof env.APPDATA === "string" && env.APPDATA.trim() !== "") {
        roots.push(path.join(path.resolve(env.APPDATA), appName));
      }
      roots.push(path.join(home, "AppData", "Local", appName));
      roots.push(path.join(home, "AppData", "Roaming", appName));
    }
  } else if (platform === "darwin") {
    roots.push(path.join(home, "Library", "Application Support", "Neha"));
    roots.push(path.join(home, "Library", "Application Support", "Neha Dev"));
  }
  if (platform !== "win32") {
    // Mirror `standard_config_directory`: an absolute XDG_CONFIG_HOME or
    // `~/.config`, with the lowercase `neha` directory name.
    const config =
      typeof env.XDG_CONFIG_HOME === "string" && path.isAbsolute(env.XDG_CONFIG_HOME)
        ? path.resolve(env.XDG_CONFIG_HOME)
        : path.join(home, ".config");
    roots.push(path.join(config, "neha"));
    // Also cover the Electron userData spellings on Linux/macOS.
    roots.push(path.join(config, "Neha"));
    roots.push(path.join(config, "Neha Dev"));
  }
  return roots;
}

/**
 * @param {string} directory
 * @param {string} label
 * @param {string} [subject]
 */
async function requireRealDirectory(directory, label, subject = "Office runtime") {
  let stat;
  try {
    stat = await fs.lstat(directory);
  } catch (error) {
    if (/** @type {OfficeErrorLike} */ (error)?.code === "ENOENT") return false;
    throw error;
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new Error(`${subject} ${label} must be a real directory, not a link`);
  }
  return true;
}

/**
 * @param {string} target
 */
async function nearestExistingPath(target) {
  let current = path.resolve(target);
  for (;;) {
    try {
      return { path: current, stat: await fs.lstat(current) };
    } catch (error) {
      if (/** @type {OfficeErrorLike} */ (error)?.code !== "ENOENT") throw error;
      const parent = path.dirname(current);
      if (parent === current) throw error;
      current = parent;
    }
  }
}

/**
 * @param {string} target
 */
async function canonicalPotentialPath(target) {
  const existing = await nearestExistingPath(target);
  const canonical = await fs.realpath(existing.path);
  return path.join(canonical, path.relative(existing.path, path.resolve(target)));
}

/**
 * Refuses a root that is a link, lies inside (or around) one of Neha's hidden
 * or user-data directories, or is reached through a link.
 * @param {string} rootDir
 * @param {{
 *   env: NodeJS.ProcessEnv,
 *   platform: string,
 *   home: string,
 *   subject: string,
 *   subdirs?: string[],
 * }} options
 */
async function assertSafeOfficeLayout(rootDir, { env, platform, home, subject, subdirs = [] }) {
  const canonicalTarget = await canonicalPotentialPath(rootDir);
  for (const root of protectedRuntimeRoots(env, platform, home)) {
    if (pathWithin(root, rootDir) || pathWithin(rootDir, root)) {
      throw new Error(`${subject} must stay outside Neha's hidden and user-data directories`);
    }
    const canonicalRoot = await canonicalPotentialPath(root);
    if (pathWithin(canonicalRoot, canonicalTarget) || pathWithin(canonicalTarget, canonicalRoot)) {
      throw new Error(`${subject} must stay outside Neha's hidden and user-data directories`);
    }
  }
  if (pathWithin(home, rootDir)) {
    let current = home;
    for (const part of path.relative(home, rootDir).split(path.sep).filter(Boolean)) {
      current = path.join(current, part);
      await requireRealDirectory(current, "path component", subject);
    }
  } else {
    const existing = await nearestExistingPath(rootDir);
    if (existing.stat.isSymbolicLink() || !existing.stat.isDirectory()) {
      throw new Error(`${subject} path must use real directories, not links`);
    }
    await requireRealDirectory(rootDir, "root", subject);
  }
  for (const relative of subdirs) {
    let current = rootDir;
    for (const part of relative.split("/")) {
      current = path.join(current, part);
      await requireRealDirectory(current, relative, subject);
    }
  }
}

/**
 * Windows scanners can briefly lock a freshly written directory.
 * @param {(from: string, to: string) => Promise<void>} rename
 * @param {string} from
 * @param {string} to
 */
async function renameSoon(rename, from, to) {
  for (let attempt = 0; ; attempt += 1) {
    try {
      await rename(from, to);
      return;
    } catch (error) {
      if (
        !["EPERM", "EBUSY"].includes(String(/** @type {OfficeErrorLike} */ (error)?.code)) ||
        attempt >= 5
      )
        throw error;
      await delay(40 * 2 ** attempt);
    }
  }
}

/**
 * Fetches an archive one hop at a time so every redirect target passes the
 * same HTTPS rule as the manifest URL before it is requested.
 * @param {string} url
 * @param {{ signal: AbortSignal, fetch: typeof fetch, allowInsecureHttp: boolean, label: string }} options
 * @returns {Promise<{ response: Response, url: string }>}
 */
async function fetchThroughRedirects(url, { signal, fetch: fetchImpl, allowInsecureHttp, label }) {
  let current = url;
  for (let hop = 0; ; hop += 1) {
    const response = await fetchImpl(current, { signal, redirect: "manual" });
    if (!REDIRECT_STATUSES.has(response.status)) return { response, url: current };
    const location = response.headers?.get?.("location");
    try {
      await response.body?.cancel();
    } catch {}
    if (hop >= MAX_REDIRECTS) throw new DownloadError("too many redirects");
    if (typeof location !== "string" || location === "") {
      throw new DownloadError(`HTTP ${response.status} without a Location header`);
    }
    let next;
    try {
      next = new URL(location, current).href;
    } catch {
      throw new DownloadError("redirected to an invalid URL");
    }
    current = validateDownloadUrl(next, {
      allowInsecureHttp,
      label,
    });
  }
}

/**
 * Maps a failed download or stream error: caller cancellations propagate
 * unchanged, integrity verdicts stay final, and deadlines/stalls/transport
 * failures become `DownloadError`.
 * @param {unknown} error
 * @param {{ caller?: AbortSignal | null, deadline?: AbortSignal, stall?: AbortSignal }} signals
 */
function mapDownloadFailure(error, { caller, deadline, stall }) {
  if (error instanceof IntegrityError || error instanceof DownloadError) return error;
  if (caller?.aborted) {
    if (error instanceof AggregateError) {
      return (
        error.errors.find((entry) => entry instanceof Error && entry.name === "AbortError") ??
        caller.reason ??
        error
      );
    }
    return error;
  }
  const failure = /** @type {OfficeErrorLike} */ (error);
  if (deadline?.aborted || stall?.aborted) return new DownloadError("timed out");
  if (failure?.name === "AbortError" || failure?.name === "TimeoutError") {
    return new DownloadError("timed out");
  }
  return new DownloadError(cleanError(error));
}

/**
 * Downloads and verifies one pinned archive. When `options.target` is omitted,
 * buffers the archive in memory and returns a `Buffer`; when `options.target`
 * is provided, streams directly to disk with optional stall detection and
 * SHA-512 integrity verification.
 * @param {string} url
 * @param {{ archive: string, size: number, sha256: string, integrity?: string }} artifact
 * @param {{
 *   signal?: AbortSignal | null,
 *   downloadTimeoutMs: number,
 *   stallTimeoutMs?: number,
 *   fetch: typeof fetch,
 *   allowInsecureHttp?: boolean,
 *   label: string,
 *   redirectLabel: string,
 *   maxArchive?: number,
 *   target?: string,
 *   nonHttpsErrorClass?: typeof Error,
 * }} options
 * @returns {Promise<Buffer | undefined>}
 */
async function downloadArchive(url, artifact, options) {
  const allowInsecureHttp = options.allowInsecureHttp === true;
  const deadline = AbortSignal.timeout(options.downloadTimeoutMs);
  const stall = options.stallTimeoutMs !== undefined ? new AbortController() : undefined;
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let stallTimer;
  const touch = () => {
    if (!stall || options.stallTimeoutMs === undefined) return;
    clearTimeout(stallTimer);
    stallTimer = setTimeout(() => stall.abort(), options.stallTimeoutMs);
  };
  touch();
  const signals = [deadline];
  if (stall) signals.push(stall.signal);
  if (options.signal) signals.push(options.signal);
  const signal = signals.length === 1 ? signals[0] : AbortSignal.any(signals);
  const failureSignals = { caller: options.signal, deadline, stall: stall?.signal };
  const sizeLimit =
    options.maxArchive !== undefined ? Math.min(artifact.size, options.maxArchive) : artifact.size;

  try {
    /** @type {Response} */
    let response;
    try {
      ({ response } = await fetchThroughRedirects(url, {
        signal,
        fetch: options.fetch,
        allowInsecureHttp,
        label: options.redirectLabel,
      }));
    } catch (error) {
      throw mapDownloadFailure(error, failureSignals);
    }
    if (!response.ok || !response.body) {
      await response.body?.cancel?.().catch(() => {});
      throw new DownloadError(`HTTP ${response.status}`);
    }
    // A fetch implementation that followed redirects on its own still lands on
    // an address that must be HTTPS; the manual walk above checks every hop.
    if (typeof response.url === "string" && response.url !== "") {
      let finalUrl;
      try {
        finalUrl = new URL(response.url);
      } catch {
        await response.body?.cancel?.().catch(() => {});
        throw new DownloadError("redirected to an invalid URL");
      }
      const allowedHttp =
        allowInsecureHttp && finalUrl.protocol === "http:" && isLoopbackHost(finalUrl.hostname);
      if (finalUrl.protocol !== "https:" && !allowedHttp) {
        await response.body?.cancel?.().catch(() => {});
        const ErrorClass = options.nonHttpsErrorClass ?? DownloadError;
        throw new ErrorClass(`${options.label} download redirected to a non-https URL`);
      }
    }

    const hash256 = createHash("sha256");
    const hash512 = artifact.integrity !== undefined ? createHash("sha512") : null;
    let size = 0;

    if (options.target !== undefined) {
      try {
        await pipeline(
          response.body,
          async function* (chunks) {
            for await (const chunk of chunks) {
              touch();
              size += chunk.length;
              if (size > sizeLimit) {
                throw new IntegrityError(
                  `${options.label} archive is too large (limit ${sizeLimit} bytes)`,
                );
              }
              hash256.update(chunk);
              hash512?.update(chunk);
              yield chunk;
            }
          },
          createWriteStream(options.target, { flags: "wx", mode: 0o600 }),
          { signal },
        );
      } catch (error) {
        throw mapDownloadFailure(error, failureSignals);
      }
      if (size !== artifact.size) {
        throw new IntegrityError(`${options.label} archive size mismatch for ${artifact.archive}`);
      }
      if (hash256.digest("hex") !== artifact.sha256) {
        throw new IntegrityError(`Checksum mismatch for ${artifact.archive}`);
      }
      if (hash512 && `sha512-${hash512.digest("base64")}` !== artifact.integrity) {
        throw new IntegrityError(`Integrity mismatch for ${artifact.archive}`);
      }
      return undefined;
    }

    const chunks = [];
    try {
      for await (const chunk of response.body) {
        touch();
        const buffer = Buffer.from(chunk);
        size += buffer.length;
        if (size > sizeLimit) {
          throw new IntegrityError(
            `${options.label} archive is too large (limit ${sizeLimit} bytes)`,
          );
        }
        hash256.update(buffer);
        hash512?.update(buffer);
        chunks.push(buffer);
      }
    } catch (error) {
      throw mapDownloadFailure(error, failureSignals);
    }
    if (size !== artifact.size) {
      throw new IntegrityError(`${options.label} archive size mismatch for ${artifact.archive}`);
    }
    if (hash256.digest("hex") !== artifact.sha256) {
      throw new IntegrityError(`Checksum mismatch for ${artifact.archive}`);
    }
    if (hash512 && `sha512-${hash512.digest("base64")}` !== artifact.integrity) {
      throw new IntegrityError(`Integrity mismatch for ${artifact.archive}`);
    }
    return Buffer.concat(chunks, size);
  } finally {
    clearTimeout(stallTimer);
  }
}

/**
 * Reads and verifies a schemaVersion=1 receipt against `digest`, then runs the
 * caller's domain-specific integrity check.
 * @param {string} receiptFile
 * @param {string} digest
 * @param {(receipt: Record<string, any>) => Promise<boolean>} verify
 * @param {{ maxReceipt?: number }} [options]
 */
async function fastPathReady(receiptFile, digest, verify, { maxReceipt = MAX_RECEIPT } = {}) {
  const receiptStat = await pathKind(receiptFile);
  if (!receiptStat?.isFile() || receiptStat.size > maxReceipt) return false;
  let receipt;
  try {
    receipt = JSON.parse(await fs.readFile(receiptFile, "utf8"));
  } catch {
    return false;
  }
  if (!isObject(receipt) || receipt.schemaVersion !== 1 || receipt.manifestDigest !== digest) {
    return false;
  }
  return await verify(receipt);
}

module.exports = {
  DownloadError,
  IntegrityError,
  MAX_RECEIPT,
  MAX_REDIRECTS,
  PLATFORMS,
  REDIRECT_STATUSES,
  SHA256,
  SUPPORTED,
  assertSafeOfficeLayout,
  canonicalPotentialPath,
  cleanError,
  downloadArchive,
  expandMirrorTemplate,
  expandMirrorValue,
  fastPathReady,
  fetchThroughRedirects,
  isLoopbackHost,
  isObject,
  nearestExistingPath,
  parseHttpsUrl,
  parseManifest,
  pathKind,
  pathWithin,
  protectedRuntimeRoots,
  renameSoon,
  requireRealDirectory,
  validateDownloadUrl,
  validateManifest,
  validateManifestPlatforms,
};
