// Prepare the managed office runtime for Local Computer: a pinned, verified
// `uv` binary plus an isolated Python 3.12 virtual environment with the
// document, PDF, and chart packages the bundled Worker image also ships.
//
// Everything lives under `<machineHome>/.neha/runtime/` (never inside
// NEHA_HOME, NEHA_COMPUTER_HOME, or the app's userData directory):
//   bin/uv(.exe) + bin/SHA256SUMS
//   python/                 UV_PYTHON_INSTALL_DIR
//   cache/uv/               UV_CACHE_DIR
//   office/                 isolated venv + runtime-receipt.json
//
// The archive is verified against the bundled manifest before it is unpacked
// by the small tar/zip readers below, then the environment is built in a
// staging directory and published with atomic directory renames. A failed run
// removes its staging directory and leaves an existing good environment alone.
const { execFile } = require("node:child_process");
const { createHash, randomUUID } = require("node:crypto");
const fs = require("node:fs/promises");
const os = require("node:os");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const { promisify } = require("node:util");
const zlib = require("node:zlib");

const MANIFEST = "manifest-v1.json";
const RUNTIME_ROOT_ENV = "NEHA_OFFICE_RUNTIME_ROOT";
/** @typedef {{ archive: string, url: string, sha256: string, size: number, format: string, binary: string, member: string }} OfficeArtifact */
/** @typedef {{ schemaVersion: number, uv: { version: string, release: string, license: string, checksums: { url: string, sha256: string }, mirrorTemplate: string, artifacts: Record<string, OfficeArtifact> }, python: { version: string, installMirror: string }, pypi: { index: string, mirror: string }, packages: Array<{ name: string, version: string }> }} OfficeManifest */
/** @typedef {{ name?: string, message?: string, stderr?: unknown, code?: string | number, signal?: string, preserveStaging?: boolean }} OfficeErrorLike */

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
const MAX_ARCHIVE = 64 * 1024 * 1024;
const MAX_BINARY = 128 * 1024 * 1024;
const MAX_TAR_BYTES = 128 * 1024 * 1024;
const MAX_RECEIPT = 64 * 1024;
const DOWNLOAD_TIMEOUT_MS = 60_000;
const COMMAND_TIMEOUT_MS = 300_000;
const SMOKE_TIMEOUT_MS = 60_000;
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308]);
const MAX_REDIRECTS = 20;
const SMOKE_IMPORT = "import docx, pptx, openpyxl, pypdf, reportlab, PIL, matplotlib, pandas";
const CHINA_TIME_ZONES = new Set([
  "Asia/Shanghai",
  "Asia/Chongqing",
  "Asia/Harbin",
  "Asia/Urumqi",
  "Asia/Kashgar",
  "Asia/Beijing",
  "Asia/Hong_Kong",
  "Asia/Macau",
  "PRC",
]);

class DownloadError extends Error {}
class IntegrityError extends Error {}

/** @param {string} [platform] @param {string} [arch] */
function supportsOfficeRuntime(platform = process.platform, arch = process.arch) {
  return Array.isArray(SUPPORTED[platform]) && SUPPORTED[platform].includes(arch);
}

/**
 * @param {string | Uint8Array} value
 */
function sha256Hex(value) {
  return createHash("sha256").update(value).digest("hex");
}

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
 * @param {unknown} template
 * @param {{ version: unknown, archive: unknown }} parts
 */
function expandMirrorTemplate(template, { version, archive }) {
  if (typeof template !== "string" || template.length === 0 || template.length > 2048) {
    throw new Error("Invalid uv mirror template");
  }
  return template.split("{version}").join(String(version)).split("{archive}").join(String(archive));
}

/** Expands an explicit mirror URL or base directory to one archive URL.
 * @param {unknown} value
 * @param {unknown} version
 * @param {string} archive
 */
function expandMirrorValue(value, version, archive) {
  if (typeof value !== "string" || value.trim() === "" || value.length > 2048) {
    throw new Error("Invalid uv mirror URL");
  }
  const trimmed = value.trim();
  if (trimmed.includes("{archive}") || trimmed.includes("{version}")) {
    return expandMirrorTemplate(trimmed, { version, archive });
  }
  let url;
  try {
    url = new URL(trimmed);
  } catch {
    throw new Error("Invalid uv mirror URL");
  }
  if (url.pathname.endsWith(`/${archive}`)) return url.href;
  return `${trimmed.replace(/\/+$/, "")}/${archive}`;
}

/**
 * @param {OfficeManifest} manifest
 * @param {OfficeArtifact} artifact
 * @param {{ env?: NodeJS.ProcessEnv, mirror?: unknown }} [options]
 */
function resolveUvMirrorRaw(manifest, artifact, options = {}) {
  const env = options.env ?? process.env;
  const configured =
    options.mirror ?? (typeof env.NEHA_UV_MIRROR === "string" ? env.NEHA_UV_MIRROR.trim() : "");
  if (configured !== undefined && configured !== "") {
    return expandMirrorValue(configured, manifest.uv.version, artifact.archive);
  }
  return expandMirrorTemplate(manifest.uv.mirrorTemplate, {
    version: manifest.uv.version,
    archive: artifact.archive,
  });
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

/** Returns the validated official and mirror URLs for one artifact.
 * @param {OfficeManifest} manifest
 * @param {OfficeArtifact} artifact
 * @param {{ env?: NodeJS.ProcessEnv, url?: unknown, mirror?: unknown, allowInsecureHttp?: boolean }} [options]
 */
function resolveUvDownloadUrls(manifest, artifact, options = {}) {
  const allowInsecureHttp = options.allowInsecureHttp === true;
  const official = validateDownloadUrl(options.url ?? artifact.url, {
    allowInsecureHttp,
    label: "uv download",
  });
  const mirror = validateDownloadUrl(resolveUvMirrorRaw(manifest, artifact, options), {
    allowInsecureHttp,
    label: "uv mirror",
  });
  return { official, mirror };
}

/**
 * @param {unknown} name
 * @param {{ directory?: boolean }} [options]
 */
function normalizeArchivePath(name, { directory = false } = {}) {
  if (typeof name !== "string" || name.length === 0 || name.length > 4096) return null;
  // biome-ignore lint/suspicious/noControlCharactersInRegex: C0 control characters are the boundary this archive path validator rejects.
  if (/[\x00-\x1f\x7f]/.test(name)) return null;
  if (name.includes("\\")) return null;
  if (name.startsWith("/") || /^[A-Za-z]:/.test(name)) return null;
  const body = directory && name.endsWith("/") ? name.slice(0, -1) : name;
  if (body.length === 0) return null;
  if (!directory && body.endsWith("/")) return null;
  const parts = body.split("/");
  if (parts.some((part) => part === "" || part === "." || part === "..")) return null;
  return parts.join("/");
}

/**
 * @param {unknown} name
 * @param {{ directory?: boolean }} [options]
 */
function validateArchiveMember(name, options = {}) {
  const normalized = normalizeArchivePath(name, options);
  if (normalized === null) throw new Error(`Unsafe uv archive member: ${name}`);
  return normalized;
}

/**
 * @param {Buffer} buffer
 * @param {number} start
 * @param {number} length
 */
function readTarString(buffer, start, length) {
  const slice = buffer.subarray(start, start + length);
  const end = slice.indexOf(0);
  return (end === -1 ? slice : slice.subarray(0, end)).toString("utf8");
}

/**
 * @param {Buffer} buffer
 * @param {number} start
 * @param {number} length
 */
function readTarOctal(buffer, start, length) {
  const raw = buffer.subarray(start, start + length);
  let end = raw.length;
  for (let index = 0; index < raw.length; index += 1) {
    if (raw[index] === 0) {
      end = index;
      break;
    }
  }
  const text = raw.subarray(0, end).toString("latin1").trim();
  if (text === "") return 0;
  if (!/^[0-7]+$/.test(text)) return NaN;
  return Number.parseInt(text, 8);
}

/**
 * @param {Buffer} bytes
 * @param {OfficeArtifact} artifact
 */
function extractFromTarGz(bytes, artifact) {
  let data;
  try {
    data = zlib.gunzipSync(bytes, { maxOutputLength: MAX_TAR_BYTES });
  } catch (error) {
    if (/** @type {OfficeErrorLike} */ (error)?.code === "ERR_BUFFER_TOO_LARGE")
      throw new Error("uv archive is too large");
    throw new Error("Invalid uv archive: not a gzip tar");
  }
  let offset = 0;
  let target = null;
  const seen = new Set();
  while (offset + 512 <= data.length) {
    const header = data.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) break;
    const stored = readTarOctal(header, 148, 8);
    let checksum = 0;
    for (let index = 0; index < 512; index += 1) {
      checksum += index >= 148 && index < 156 ? 0x20 : header[index];
    }
    if (!Number.isFinite(stored) || stored !== checksum) {
      throw new Error("Invalid uv archive: bad tar header checksum");
    }
    const name = readTarString(header, 0, 100);
    const prefix = readTarString(header, 345, 155);
    const fullName = prefix ? `${prefix}/${name}` : name;
    const size = readTarOctal(header, 124, 12);
    const type = header[156] === 0 ? "0" : String.fromCharCode(header[156]);
    const dataStart = offset + 512;
    const dataEnd = dataStart + size;
    if (!Number.isSafeInteger(size) || size < 0 || dataEnd > data.length) {
      throw new Error(`Invalid uv archive member size: ${fullName}`);
    }
    if (type === "5") {
      validateArchiveMember(fullName, { directory: true });
    } else if (type === "0") {
      const member = validateArchiveMember(fullName);
      if (seen.has(member)) throw new Error(`Duplicate uv archive member: ${member}`);
      seen.add(member);
      if (member === artifact.member) {
        if (size > MAX_BINARY) throw new Error("uv binary is too large");
        target = Buffer.from(data.subarray(dataStart, dataEnd));
      }
    } else if (type === "1" || type === "2") {
      throw new Error(`Unsupported uv archive link member: ${fullName || "(unnamed)"}`);
    } else {
      throw new Error(`Unsupported uv archive member type: ${fullName || "(unnamed)"}`);
    }
    offset = dataStart + Math.ceil(size / 512) * 512;
  }
  if (!target || target.length === 0)
    throw new Error(`Missing uv archive member: ${artifact.member}`);
  return target;
}

/**
 * @param {Buffer} bytes
 * @param {OfficeArtifact} artifact
 */
function extractFromZip(bytes, artifact) {
  const minimumEocd = 22;
  if (bytes.length < minimumEocd) throw new Error("Invalid uv archive: missing zip directory");
  let eocd = -1;
  const earliest = Math.max(0, bytes.length - minimumEocd - 0xffff);
  for (let index = bytes.length - minimumEocd; index >= earliest; index -= 1) {
    if (bytes.readUInt32LE(index) === 0x06054b50) {
      eocd = index;
      break;
    }
  }
  if (eocd < 0) throw new Error("Invalid uv archive: missing zip directory");
  const disk = bytes.readUInt16LE(eocd + 4);
  const directoryDisk = bytes.readUInt16LE(eocd + 6);
  const entriesOnDisk = bytes.readUInt16LE(eocd + 8);
  const entries = bytes.readUInt16LE(eocd + 10);
  const directorySize = bytes.readUInt32LE(eocd + 12);
  const directoryOffset = bytes.readUInt32LE(eocd + 16);
  if (disk !== 0 || directoryDisk !== 0 || entriesOnDisk !== entries) {
    throw new Error("Unsupported multi-disk uv archive");
  }
  if (entries === 0xffff || directorySize === 0xffffffff || directoryOffset === 0xffffffff) {
    throw new Error("Unsupported zip64 uv archive");
  }
  if (directoryOffset + directorySize > bytes.length) {
    throw new Error("Invalid uv archive directory bounds");
  }
  let cursor = directoryOffset;
  let target = null;
  const seen = new Set();
  for (let index = 0; index < entries; index += 1) {
    if (cursor + 46 > bytes.length || bytes.readUInt32LE(cursor) !== 0x02014b50) {
      throw new Error("Invalid uv archive directory entry");
    }
    const flags = bytes.readUInt16LE(cursor + 8);
    const method = bytes.readUInt16LE(cursor + 10);
    const compressedSize = bytes.readUInt32LE(cursor + 20);
    const uncompressedSize = bytes.readUInt32LE(cursor + 24);
    const nameLength = bytes.readUInt16LE(cursor + 28);
    const extraLength = bytes.readUInt16LE(cursor + 30);
    const commentLength = bytes.readUInt16LE(cursor + 32);
    const externalAttributes = bytes.readUInt32LE(cursor + 38);
    const localOffset = bytes.readUInt32LE(cursor + 42);
    const nameEnd = cursor + 46 + nameLength;
    if (nameEnd + extraLength + commentLength > bytes.length) {
      throw new Error("Invalid uv archive member name");
    }
    const name = bytes.toString("utf8", cursor + 46, nameEnd);
    cursor = nameEnd + extraLength + commentLength;
    if (flags & 0x1) throw new Error("Encrypted uv archive members are not supported");
    if (
      uncompressedSize === 0xffffffff ||
      compressedSize === 0xffffffff ||
      localOffset === 0xffffffff
    ) {
      throw new Error("Unsupported zip64 uv archive member");
    }
    const mode = (externalAttributes >>> 16) & 0xffff;
    const fileType = mode & 0o170000;
    if (fileType === 0o120000) {
      throw new Error(`Unsupported uv archive link member: ${name}`);
    }
    if (fileType !== 0 && fileType !== 0o100000 && fileType !== 0o040000) {
      throw new Error(`Unsupported uv archive member type: ${name}`);
    }
    if (name.endsWith("/") || fileType === 0o040000) {
      validateArchiveMember(name, { directory: true });
      continue;
    }
    const member = validateArchiveMember(name);
    if (seen.has(member)) throw new Error(`Duplicate uv archive member: ${member}`);
    seen.add(member);
    if (uncompressedSize > MAX_BINARY) throw new Error("uv archive member is too large");
    if (member !== artifact.member) continue;
    if (localOffset + 30 > bytes.length || bytes.readUInt32LE(localOffset) !== 0x04034b50) {
      throw new Error("Invalid uv archive local header");
    }
    const localFlags = bytes.readUInt16LE(localOffset + 6);
    const localMethod = bytes.readUInt16LE(localOffset + 8);
    const localNameLength = bytes.readUInt16LE(localOffset + 26);
    const localExtraLength = bytes.readUInt16LE(localOffset + 28);
    const localNameEnd = localOffset + 30 + localNameLength;
    if (localNameEnd + localExtraLength > bytes.length) {
      throw new Error("Invalid uv archive local header");
    }
    if (bytes.toString("utf8", localOffset + 30, localNameEnd) !== name) {
      throw new Error("Invalid uv archive member name");
    }
    if (localMethod !== method || localFlags & 0x1) {
      throw new Error("Invalid uv archive member header");
    }
    const dataStart = localNameEnd + localExtraLength;
    const dataEnd = dataStart + compressedSize;
    if (dataEnd > bytes.length) throw new Error("Invalid uv archive member bounds");
    const compressed = bytes.subarray(dataStart, dataEnd);
    let output;
    if (method === 0) {
      output = Buffer.from(compressed);
    } else if (method === 8) {
      try {
        output = zlib.inflateRawSync(compressed, { maxOutputLength: MAX_BINARY });
      } catch {
        throw new Error("Invalid uv archive member data");
      }
    } else {
      throw new Error("Unsupported uv archive compression method");
    }
    if (output.length !== uncompressedSize) {
      throw new Error("uv archive member size mismatch");
    }
    target = output;
  }
  if (!target || target.length === 0)
    throw new Error(`Missing uv archive member: ${artifact.member}`);
  return target;
}

/** Validates every member path and returns just the regular uv binary bytes.
 * @param {Buffer} archive
 * @param {OfficeArtifact} artifact
 */
function extractUvBinary(archive, artifact) {
  if (!Buffer.isBuffer(archive)) throw new Error("Invalid uv archive");
  if (
    !isObject(artifact) ||
    typeof artifact.member !== "string" ||
    typeof artifact.format !== "string"
  ) {
    throw new Error("Invalid uv artifact");
  }
  const member = validateArchiveMember(artifact.member);
  if (artifact.format === "tar.gz") return extractFromTarGz(archive, { ...artifact, member });
  if (artifact.format === "zip") return extractFromZip(archive, { ...artifact, member });
  throw new Error(`Unsupported uv archive format: ${artifact.format}`);
}

/**
 * @param {unknown} manifest
 * @returns {OfficeManifest}
 */
function validateManifest(manifest) {
  if (!isObject(manifest) || manifest.schemaVersion !== 1) {
    throw new Error("Invalid office runtime manifest");
  }
  const uv = manifest.uv;
  if (!isObject(uv) || typeof uv.version !== "string" || !/^\d+\.\d+\.\d+/.test(uv.version)) {
    throw new Error("Invalid office runtime manifest uv version");
  }
  if (!isObject(uv.checksums)) throw new Error("Invalid office runtime manifest checksums");
  parseHttpsUrl(uv.checksums.url, "office runtime manifest checksums URL");
  if (typeof uv.checksums.sha256 !== "string" || !SHA256.test(uv.checksums.sha256)) {
    throw new Error("Invalid office runtime manifest checksums digest");
  }
  if (typeof uv.mirrorTemplate !== "string" || !uv.mirrorTemplate.includes("{archive}")) {
    throw new Error("Invalid office runtime manifest mirror template");
  }
  parseHttpsUrl(
    expandMirrorTemplate(uv.mirrorTemplate, { version: uv.version, archive: "uv-probe.tar.gz" }),
    "office runtime manifest mirror template",
  );
  if (!isObject(uv.artifacts)) throw new Error("Invalid office runtime manifest artifacts");
  const keys = Object.keys(uv.artifacts).sort();
  if (
    keys.length !== PLATFORMS.length ||
    keys.some((key, index) => key !== [...PLATFORMS].sort()[index])
  ) {
    throw new Error("Invalid office runtime manifest platforms");
  }
  /** @type {Record<string, any>} */
  const artifacts = {};
  for (const platformKey of PLATFORMS) {
    const artifact = uv.artifacts[platformKey];
    if (!isObject(artifact))
      throw new Error(`Invalid office runtime manifest artifact: ${platformKey}`);
    const isWindows = platformKey.startsWith("win32-");
    const format = isWindows ? "zip" : "tar.gz";
    const binary = isWindows ? "uv.exe" : "uv";
    if (
      typeof artifact.archive !== "string" ||
      artifact.archive.length === 0 ||
      artifact.archive.length > 255 ||
      artifact.archive.includes("/") ||
      artifact.archive.includes("\\") ||
      !artifact.archive.endsWith(format === "zip" ? ".zip" : ".tar.gz")
    ) {
      throw new Error(`Invalid office runtime manifest archive: ${platformKey}`);
    }
    if (artifact.format !== format) {
      throw new Error(`Invalid office runtime manifest format: ${platformKey}`);
    }
    if (artifact.binary !== binary) {
      throw new Error(`Invalid office runtime manifest binary: ${platformKey}`);
    }
    const url = parseHttpsUrl(artifact.url, `office runtime manifest URL: ${platformKey}`);
    if (!url.pathname.endsWith(`/${artifact.archive}`)) {
      throw new Error(`Invalid office runtime manifest URL: ${platformKey}`);
    }
    if (typeof artifact.sha256 !== "string" || !SHA256.test(artifact.sha256)) {
      throw new Error(`Invalid office runtime manifest sha256: ${platformKey}`);
    }
    if (!Number.isSafeInteger(artifact.size) || artifact.size <= 0 || artifact.size > MAX_ARCHIVE) {
      throw new Error(`Invalid office runtime manifest size: ${platformKey}`);
    }
    if (normalizeArchivePath(artifact.member) === null) {
      throw new Error(`Invalid office runtime manifest member: ${platformKey}`);
    }
    artifacts[platformKey] = artifact;
  }
  const python = manifest.python;
  if (
    !isObject(python) ||
    typeof python.version !== "string" ||
    !/^\d+\.\d+$/.test(python.version)
  ) {
    throw new Error("Invalid office runtime manifest python version");
  }
  parseHttpsUrl(python.installMirror, "office runtime manifest python mirror");
  const pypi = manifest.pypi;
  if (!isObject(pypi)) throw new Error("Invalid office runtime manifest pypi");
  parseHttpsUrl(pypi.index, "office runtime manifest pypi index");
  parseHttpsUrl(pypi.mirror, "office runtime manifest pypi mirror");
  if (!Array.isArray(manifest.packages) || manifest.packages.length === 0) {
    throw new Error("Invalid office runtime manifest packages");
  }
  const names = new Set();
  const packages = manifest.packages.map((entry) => {
    if (
      !isObject(entry) ||
      typeof entry.name !== "string" ||
      !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(entry.name) ||
      names.has(entry.name) ||
      typeof entry.version !== "string" ||
      !/^[0-9A-Za-z][0-9A-Za-z._+-]*$/.test(entry.version)
    ) {
      throw new Error("Invalid office runtime manifest package");
    }
    names.add(entry.name);
    return { name: entry.name, version: entry.version };
  });
  return {
    schemaVersion: 1,
    uv: {
      version: uv.version,
      release: uv.release,
      license: uv.license,
      checksums: { url: uv.checksums.url, sha256: uv.checksums.sha256 },
      mirrorTemplate: uv.mirrorTemplate,
      artifacts,
    },
    python: { version: python.version, installMirror: python.installMirror },
    pypi: { index: pypi.index, mirror: pypi.mirror },
    packages,
  };
}

/**
 * @param {unknown} input
 * @returns {OfficeManifest}
 */
function parseManifest(input) {
  /** @type {any} */
  let value = input;
  if (Buffer.isBuffer(input) || input instanceof Uint8Array) {
    value = Buffer.from(input).toString("utf8");
  }
  if (typeof value === "string") {
    try {
      value = JSON.parse(value);
    } catch {
      throw new Error("Invalid office runtime manifest JSON");
    }
  }
  return validateManifest(value);
}

/**
 * @param {Uint8Array} bytes
 */
function manifestDigest(bytes) {
  return sha256Hex(bytes);
}

/**
 * @param {{ env?: NodeJS.ProcessEnv, platform?: string, home?: string }} [options]
 */
function machineHome(options = {}) {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  if (typeof options.home === "string" && options.home !== "") return path.resolve(options.home);
  if (platform === "win32") {
    if (env.USERPROFILE) return path.resolve(env.USERPROFILE);
    if (env.HOME) return path.resolve(env.HOME);
    if (env.HOMEDRIVE && env.HOMEPATH) return path.resolve(`${env.HOMEDRIVE}${env.HOMEPATH}`);
  } else if (env.HOME) {
    return path.resolve(env.HOME);
  }
  return os.homedir();
}

/**
 * @param {{ env?: NodeJS.ProcessEnv, platform?: string, home?: string, runtimeRoot?: string }} [options]
 */
function resolveRuntimeRoot(options = {}) {
  const env = options.env ?? process.env;
  if (typeof options.runtimeRoot === "string" && options.runtimeRoot.trim() !== "") {
    return path.resolve(options.runtimeRoot);
  }
  const override = env[RUNTIME_ROOT_ENV];
  if (typeof override === "string" && override.trim() !== "") {
    return path.resolve(override.trim());
  }
  return path.join(machineHome(options), ".neha", "runtime");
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

/** The directories the runtime must never overlap: Neha's hidden stores.
 * @param {NodeJS.ProcessEnv} env
 * @param {string} platform
 * @param {string} home
 */
function protectedRuntimeRoots(env, platform, home) {
  const roots = [];
  for (const key of ["NEHA_HOME", "NEHA_COMPUTER_HOME", "NEHA_DESKTOP_HOME"]) {
    if (typeof env[key] === "string" && env[key].trim() !== "") {
      roots.push(path.resolve(env[key]));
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
 */
async function requireRealDirectory(directory, label) {
  let stat;
  try {
    stat = await fs.lstat(directory);
  } catch (error) {
    if (/** @type {OfficeErrorLike} */ (error)?.code === "ENOENT") return false;
    throw error;
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new Error(`Office runtime ${label} must be a real directory, not a link`);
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
 * @param {string} runtimeRoot
 * @param {{ env?: NodeJS.ProcessEnv, platform?: string, home?: string, runtimeRoot?: string }} options
 */
async function assertSafeRuntimeLayout(runtimeRoot, options) {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const home = path.resolve(machineHome({ ...options, env, platform }));
  const canonicalRuntime = await canonicalPotentialPath(runtimeRoot);
  for (const root of protectedRuntimeRoots(env, platform, home)) {
    if (pathWithin(root, runtimeRoot) || pathWithin(runtimeRoot, root)) {
      throw new Error("Office runtime must stay outside Neha's hidden and user-data directories");
    }
    const canonicalRoot = await canonicalPotentialPath(root);
    if (
      pathWithin(canonicalRoot, canonicalRuntime) ||
      pathWithin(canonicalRuntime, canonicalRoot)
    ) {
      throw new Error("Office runtime must stay outside Neha's hidden and user-data directories");
    }
  }
  if (pathWithin(home, runtimeRoot)) {
    let current = home;
    for (const part of path.relative(home, runtimeRoot).split(path.sep).filter(Boolean)) {
      current = path.join(current, part);
      await requireRealDirectory(current, "path component");
    }
  } else {
    const existing = await nearestExistingPath(runtimeRoot);
    if (existing.stat.isSymbolicLink() || !existing.stat.isDirectory()) {
      throw new Error("Office runtime path must use real directories, not links");
    }
    await requireRealDirectory(runtimeRoot, "root");
  }
  for (const relative of ["bin", "python", "cache", "cache/uv", "office"]) {
    let current = runtimeRoot;
    for (const part of relative.split("/")) {
      current = path.join(current, part);
      await requireRealDirectory(current, relative);
    }
  }
}

/**
 * @param {string} platform
 */
function uvBinaryName(platform) {
  return platform === "win32" ? "uv.exe" : "uv";
}

/**
 * @param {string} platform
 */
function pythonRelPathFor(platform) {
  return platform === "win32" ? "Scripts/python.exe" : "bin/python";
}

/**
 * @param {string} pythonVersion
 * @param {string} platform
 */
function sitePackagesRelative(pythonVersion, platform) {
  return platform === "win32" ? "Lib/site-packages" : `lib/python${pythonVersion}/site-packages`;
}

/**
 * @param {{ env?: NodeJS.ProcessEnv, locale?: unknown, timeZone?: unknown }} [options]
 */
function prefersMirror(options = {}) {
  const env = options.env ?? process.env;
  const tags = [];
  if (typeof options.locale === "string" && options.locale !== "") tags.push(options.locale);
  for (const key of ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"]) {
    if (typeof env[key] === "string" && env[key] !== "") tags.push(...env[key].split(":"));
  }
  if (tags.length === 0) {
    try {
      tags.push(new Intl.DateTimeFormat().resolvedOptions().locale);
    } catch {}
  }
  if (tags.some((tag) => /^zh(?:[-_.@]|$)/i.test(String(tag).trim()))) return true;
  let zone = options.timeZone;
  if (zone === undefined) zone = typeof env.TZ === "string" && env.TZ !== "" ? env.TZ : undefined;
  if (zone === undefined) {
    try {
      zone = new Intl.DateTimeFormat().resolvedOptions().timeZone;
    } catch {}
  }
  return typeof zone === "string" && CHINA_TIME_ZONES.has(zone.trim());
}

/**
 * Builds the environment for every managed `uv` child process.
 *
 * The managed defaults keep Python downloads, the venv, and the cache inside
 * the runtime root, and force uv's managed Python so a Windows Store
 * `WindowsApps/python.exe` stub is never selected. Which Python uv uses is
 * never inherited: `UV_PYTHON_PREFERENCE` and `UV_PYTHON_INSTALL_DIR` are
 * forced whatever the host holds, because a venv built on a system or custom
 * interpreter is one the daemon later refuses. The deprecated managed-Python
 * switches conflict with the forced preference, so they are dropped. Every
 * other variable already set by the caller (including explicit `UV_*`
 * settings) wins and is never overwritten; the cache directory and the
 * domestic mirrors only fill in variables that are unset.
 *
 * @param {Record<string, any>} [baseEnv]
 * @param {{ runtimeRoot?: string, manifest?: any, mirror?: boolean }} [options]
 */
function buildUvEnvironment(baseEnv, { runtimeRoot, manifest, mirror = false } = {}) {
  const env = { ...(baseEnv ?? {}) };
  env.UV_PYTHON_PREFERENCE = "only-managed";
  env.UV_PYTHON_INSTALL_DIR = path.join(/** @type {string} */ (runtimeRoot), "python");
  // uv refuses a call that sets either of these together with
  // `UV_PYTHON_PREFERENCE`, so the host's copy must not reach the child.
  delete env.UV_MANAGED_PYTHON;
  delete env.UV_NO_MANAGED_PYTHON;
  /** @type {Record<string, any>} */
  const defaults = {
    UV_CACHE_DIR: path.join(/** @type {string} */ (runtimeRoot), "cache", "uv"),
  };
  if (mirror) {
    /** @type {any} */
    const runtimeManifest = manifest;
    defaults.UV_PYTHON_INSTALL_MIRROR = runtimeManifest.python.installMirror;
    defaults.UV_DEFAULT_INDEX = runtimeManifest.pypi.mirror;
  }
  for (const [key, value] of Object.entries(defaults)) {
    if (env[key] === undefined) env[key] = value;
  }
  env.MPLBACKEND = "Agg";
  return env;
}

/**
 * @param {string} pythonVersion
 * @param {string} officeDir
 */
function venvArgs(pythonVersion, officeDir) {
  // `--relocatable` makes console scripts and activation scripts resolve the
  // interpreter relative to the environment, so moving the staged venv into
  // its final `office/` directory does not leave stale absolute shebangs.
  return ["venv", "--python", pythonVersion, "--relocatable", officeDir];
}

/**
 * @param {string} pythonPath
 * @param {Array<{ name: string, version: string }>} packages
 */
function pipInstallArgs(pythonPath, packages) {
  // `--only-binary :all:` refuses every source distribution, so no package's
  // build backend ever runs on the machine during the install.
  return [
    "pip",
    "install",
    "--python",
    pythonPath,
    "--only-binary",
    ":all:",
    ...packages.map(({ name, version }) => `${name}==${version}`),
  ];
}

function smokeImportArgs() {
  return ["-c", SMOKE_IMPORT];
}

function sitecustomizeSource() {
  return `# Managed by Neha Desktop for the isolated office runtime.
#
# This file is imported automatically when this virtual environment starts.
# It imports nothing heavy: a tiny import hook applies the chart defaults only
# when a script imports matplotlib, so other commands pay no startup cost.
# Every step is wrapped so a broken configuration never blocks Python.
import os

_ENV_BACKEND = os.environ.get("MPLBACKEND")
if not _ENV_BACKEND:
    os.environ["MPLBACKEND"] = "Agg"

_CJK_FONTS = (
    "Microsoft YaHei",
    "PingFang SC",
    "Hiragino Sans GB",
    "WenQuanYi Zen Hei",
    "Noto Sans CJK SC",
    "SimHei",
    "DejaVu Sans",
)


def _configure_matplotlib(matplotlib):
    try:
        if not _ENV_BACKEND:
            matplotlib.use("Agg", force=False)
        rc = matplotlib.rcParams
        if not _ENV_BACKEND:
            rc["backend"] = "Agg"
        rc["font.family"] = "sans-serif"
        rc["font.sans-serif"] = list(_CJK_FONTS)
        rc["axes.unicode_minus"] = False
    except Exception:
        pass


class _ConfiguredMatplotlibLoader:
    def __init__(self, loader):
        self._loader = loader

    def create_module(self, spec):
        create = getattr(self._loader, "create_module", None)
        return create(spec) if create is not None else None

    def exec_module(self, module):
        self._loader.exec_module(module)
        try:
            _configure_matplotlib(module)
        except Exception:
            pass

    def __getattr__(self, name):
        return getattr(self._loader, name)


class _MatplotlibFinder:
    def find_spec(self, fullname, path=None, target=None):
        if fullname != "matplotlib":
            return None
        try:
            import sys

            for finder in tuple(sys.meta_path):
                if finder is self:
                    continue
                find = getattr(finder, "find_spec", None)
                if find is None:
                    continue
                spec = find(fullname, path, target)
                if spec is not None:
                    break
            else:
                return None
            loader = spec.loader
            if (
                loader is not None
                and hasattr(loader, "exec_module")
                and not isinstance(loader, _ConfiguredMatplotlibLoader)
            ):
                spec.loader = _ConfiguredMatplotlibLoader(loader)
            return spec
        except Exception:
            return None


def _install():
    import sys

    if "matplotlib" in sys.modules:
        _configure_matplotlib(sys.modules["matplotlib"])
        return
    if not any(isinstance(finder, _MatplotlibFinder) for finder in sys.meta_path):
        sys.meta_path.insert(0, _MatplotlibFinder())


try:
    _install()
except Exception:
    pass
`;
}

/**
 * @param {AbortSignal | null | undefined} signal
 * @param {number} timeoutMs
 */
function combinedSignal(signal, timeoutMs) {
  const timeout = AbortSignal.timeout(timeoutMs);
  return signal ? AbortSignal.any([signal, timeout]) : timeout;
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
 * @param {string} command
 * @param {string[]} args
 * @param {{ env?: NodeJS.ProcessEnv, cwd?: string, timeoutMs: number, signal?: AbortSignal | null }} options
 */
async function execFileDefault(command, args, { env, cwd, timeoutMs, signal }) {
  const runSignal = combinedSignal(signal, timeoutMs);
  try {
    return await promisify(execFile)(command, args, {
      env,
      cwd,
      encoding: "utf8",
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
      signal: runSignal,
    });
  } catch (error) {
    if (signal?.aborted) throw error;
    const failure = /** @type {OfficeErrorLike} */ (error);
    if (failure?.name === "AbortError" || failure?.name === "TimeoutError") {
      throw new Error(`timed out after ${timeoutMs} ms`);
    }
    const stderr = typeof failure?.stderr === "string" ? failure.stderr.trim() : "";
    const detail = stderr
      ? cleanError({ message: stderr.split(/\r?\n/).filter(Boolean).slice(-3).join(" | ") })
      : "";
    let reason;
    if (typeof failure?.code === "string") reason = `failed to start (${failure.code})`;
    else if (failure?.signal) reason = `terminated by ${failure.signal}`;
    else if (Number.isInteger(failure?.code)) reason = `exited with code ${failure.code}`;
    else reason = cleanError(error);
    throw new Error(`${reason}${detail ? `: ${detail}` : ""}`);
  }
}

/**
 * Fetches the archive one hop at a time so every redirect target passes the
 * same HTTPS rule as the manifest URL before it is requested. A 3xx answer
 * without a usable `Location`, an over-long chain, or a downgrade to plain
 * HTTP is refused; the body is read only from the final non-redirect answer.
 *
 * @param {string} url
 * @param {{ signal: AbortSignal, fetch: typeof fetch, allowInsecureHttp: boolean }} options
 * @returns {Promise<{ response: Response, url: string }>}
 */
async function fetchThroughRedirects(url, { signal, fetch: fetchImpl, allowInsecureHttp }) {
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
      label: "uv download redirect",
    });
  }
}

/**
 * @param {string} url
 * @param {OfficeArtifact} artifact
 * @param {{ signal?: AbortSignal | null, downloadTimeoutMs: number, fetch: typeof fetch, allowInsecureHttp?: boolean }} options
 */
async function downloadArchive(url, artifact, options) {
  const signal = combinedSignal(options.signal, options.downloadTimeoutMs);
  const allowInsecureHttp = options.allowInsecureHttp === true;
  /** @type {Response} */
  let response;
  try {
    ({ response } = await fetchThroughRedirects(url, {
      signal,
      fetch: options.fetch,
      allowInsecureHttp,
    }));
  } catch (error) {
    if (options.signal?.aborted) throw error;
    if (error instanceof DownloadError) throw error;
    const failure = /** @type {OfficeErrorLike} */ (error);
    if (failure?.name === "AbortError" || failure?.name === "TimeoutError") {
      throw new DownloadError("timed out");
    }
    throw new DownloadError(cleanError(error));
  }
  if (!response.ok || !response.body) {
    throw new DownloadError(`HTTP ${response.status}`);
  }
  // A fetch implementation that followed redirects on its own still lands on
  // an address that must be HTTPS; the manual walk above checks every hop.
  if (typeof response.url === "string" && response.url !== "") {
    let finalUrl;
    try {
      finalUrl = new URL(response.url);
    } catch {
      throw new DownloadError("redirected to an invalid URL");
    }
    const allowedHttp =
      allowInsecureHttp && finalUrl.protocol === "http:" && isLoopbackHost(finalUrl.hostname);
    if (finalUrl.protocol !== "https:" && !allowedHttp) {
      throw new Error("uv download redirected to a non-https URL");
    }
  }
  const chunks = [];
  let size = 0;
  const hash = createHash("sha256");
  try {
    for await (const chunk of response.body) {
      const buffer = Buffer.from(chunk);
      size += buffer.length;
      if (size > artifact.size || size > MAX_ARCHIVE) {
        throw new IntegrityError(
          `uv archive is too large (limit ${Math.min(artifact.size, MAX_ARCHIVE)} bytes)`,
        );
      }
      hash.update(buffer);
      chunks.push(buffer);
    }
  } catch (error) {
    if (error instanceof IntegrityError) throw error;
    if (options.signal?.aborted) throw error;
    const failure = /** @type {OfficeErrorLike} */ (error);
    if (failure?.name === "AbortError" || failure?.name === "TimeoutError") {
      throw new DownloadError("timed out");
    }
    throw new DownloadError(cleanError(error));
  }
  if (size !== artifact.size) {
    throw new IntegrityError(`uv archive size mismatch for ${artifact.archive}`);
  }
  if (hash.digest("hex") !== artifact.sha256) {
    throw new IntegrityError(`Checksum mismatch for ${artifact.archive}`);
  }
  return Buffer.concat(chunks, size);
}

/**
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
 * @param {string} file
 */
async function pathKind(file) {
  try {
    return await fs.lstat(file);
  } catch (error) {
    if (/** @type {OfficeErrorLike} */ (error)?.code === "ENOENT") return null;
    throw error;
  }
}

/**
 * @param {string} file
 */
async function regularFileExists(file) {
  try {
    const stat = await fs.stat(file);
    return stat.isFile();
  } catch {
    return false;
  }
}

/**
 * @param {string} runtimeRoot
 * @param {string} digest
 * @param {string} platform
 */
async function fastPathReady(runtimeRoot, digest, platform) {
  const uv = path.join(runtimeRoot, "bin", uvBinaryName(platform));
  const uvStat = await pathKind(uv);
  if (!uvStat || !uvStat.isFile()) return false;
  const officeDir = path.join(runtimeRoot, "office");
  const receiptFile = path.join(officeDir, "runtime-receipt.json");
  let receipt;
  try {
    const stat = await fs.lstat(receiptFile);
    if (!stat.isFile() || stat.size > MAX_RECEIPT) return false;
    receipt = JSON.parse(await fs.readFile(receiptFile, "utf8"));
  } catch {
    return false;
  }
  if (!isObject(receipt) || receipt.schemaVersion !== 1 || receipt.manifestDigest !== digest) {
    return false;
  }
  const expectedPython = pythonRelPathFor(platform);
  if (receipt.pythonRelPath !== expectedPython) return false;
  return regularFileExists(path.join(officeDir, ...expectedPython.split("/")));
}

/**
 * @param {string} runtimeRoot
 * @param {string} stagingRoot
 * @param {(from: string, to: string) => Promise<void>} rename
 * @param {(message: string, detail?: string) => void} log
 */
async function publishInstall(runtimeRoot, stagingRoot, rename, log) {
  const liveBin = path.join(runtimeRoot, "bin");
  const liveOffice = path.join(runtimeRoot, "office");
  const stagedBin = path.join(stagingRoot, "bin");
  const stagedOffice = path.join(stagingRoot, "office");
  const backupBin = path.join(stagingRoot, "previous-bin");
  const backupOffice = path.join(stagingRoot, "previous-office");
  let binBackedUp = false;
  let binPublished = false;
  let officeBackedUp = false;
  let officePublished = false;
  let preserveStaging = false;
  try {
    try {
      await renameSoon(rename, liveBin, backupBin);
      binBackedUp = true;
    } catch (error) {
      if (/** @type {OfficeErrorLike} */ (error)?.code !== "ENOENT") throw error;
    }
    await renameSoon(rename, stagedBin, liveBin);
    binPublished = true;
    try {
      await renameSoon(rename, liveOffice, backupOffice);
      officeBackedUp = true;
    } catch (error) {
      if (/** @type {OfficeErrorLike} */ (error)?.code !== "ENOENT") throw error;
    }
    await renameSoon(rename, stagedOffice, liveOffice);
    officePublished = true;
  } catch (error) {
    if (officePublished) {
      try {
        await renameSoon(rename, liveOffice, path.join(stagingRoot, "failed-office"));
        officePublished = false;
      } catch (restoreError) {
        preserveStaging = true;
        log("could not remove the failed office environment:", cleanError(restoreError));
      }
    }
    if (officeBackedUp) {
      try {
        await renameSoon(rename, backupOffice, liveOffice);
        officeBackedUp = false;
      } catch (restoreError) {
        preserveStaging = true;
        log("could not restore the previous office environment:", cleanError(restoreError));
      }
    }
    if (binPublished) {
      try {
        await renameSoon(rename, liveBin, path.join(stagingRoot, "failed-bin"));
        binPublished = false;
      } catch (restoreError) {
        preserveStaging = true;
        log("could not remove the failed uv binary:", cleanError(restoreError));
      }
    }
    if (binBackedUp) {
      try {
        await renameSoon(rename, backupBin, liveBin);
        binBackedUp = false;
      } catch (restoreError) {
        preserveStaging = true;
        log("could not restore the previous uv binary:", cleanError(restoreError));
      }
    }
    if (preserveStaging) /** @type {OfficeErrorLike} */ (error).preserveStaging = true;
    throw error;
  }
}

/**
 * Ensures the managed office runtime is installed and verified.
 *
 * Resolves `{ changed: false }` on the idempotent fast path, `{ changed: true }`
 * when a new environment was published, and `{ changed: false, skipped: true }`
 * when disabled by `NEHA_OFFICE_RUNTIME=0` or on an unsupported host.
 *
 * @param {Record<string, any>} [options]
 * @returns {Promise<{ changed: boolean, skipped?: boolean }>}
 */
async function ensureOfficeRuntime(options = {}) {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  if (String(env.NEHA_OFFICE_RUNTIME ?? "").trim() === "0") {
    return { changed: false, skipped: true };
  }
  if (!supportsOfficeRuntime(platform, arch)) return { changed: false, skipped: true };
  if (options.signal?.aborted) throw new Error("office runtime install was cancelled");
  const runtimeRoot = resolveRuntimeRoot({ ...options, env, platform });
  await assertSafeRuntimeLayout(runtimeRoot, { ...options, env, platform });
  const manifestPath =
    options.manifestPath ??
    path.join(__dirname, "..", "..", "..", "eng", "office-runtime", MANIFEST);
  const manifestBytes = await fs.readFile(manifestPath);
  const manifest = parseManifest(manifestBytes);
  const digest = manifestDigest(manifestBytes);
  if (await fastPathReady(runtimeRoot, digest, platform)) return { changed: false };
  const artifact = manifest.uv.artifacts[`${platform}-${arch}`];
  if (!artifact) throw new Error(`No office runtime artifact for ${platform}-${arch}`);
  const pythonVersion = manifest.python.version;
  const relPath = pythonRelPathFor(platform);
  const binaryName = uvBinaryName(platform);
  const log = typeof options.log === "function" ? options.log : () => {};
  const fetchImpl = options.fetch ?? globalThis.fetch;
  if (typeof fetchImpl !== "function") throw new Error("Office runtime downloads need fetch");
  const rename = options.rename ?? fs.rename;
  const runCommand = options.runCommand ?? execFileDefault;
  const downloadTimeoutMs =
    Number.isFinite(options.downloadTimeoutMs) && options.downloadTimeoutMs > 0
      ? options.downloadTimeoutMs
      : DOWNLOAD_TIMEOUT_MS;
  const commandTimeoutMs =
    Number.isFinite(options.commandTimeoutMs) && options.commandTimeoutMs > 0
      ? options.commandTimeoutMs
      : COMMAND_TIMEOUT_MS;
  const smokeTimeoutMs =
    Number.isFinite(options.smokeTimeoutMs) && options.smokeTimeoutMs > 0
      ? options.smokeTimeoutMs
      : SMOKE_TIMEOUT_MS;
  const baseEnv = env;
  const allowInsecureHttp = options.allowInsecureHttp === true;
  const urls = resolveUvDownloadUrls(manifest, artifact, {
    env,
    url: options.url,
    mirror: options.mirror,
    allowInsecureHttp,
  });
  const explicitMirror = typeof env.NEHA_UV_MIRROR === "string" && env.NEHA_UV_MIRROR.trim() !== "";
  const state = {
    preferMirror:
      prefersMirror({ env, locale: options.locale, timeZone: options.timeZone }) || explicitMirror,
  };
  const stagingRoot = path.join(runtimeRoot, `.staging-${randomUUID()}`);
  let preserveStaging = false;
  try {
    await fs.mkdir(runtimeRoot, { recursive: true, mode: 0o700 });
    if (!(await requireRealDirectory(runtimeRoot, "runtime"))) {
      throw new Error("Office runtime root was not created");
    }
    for (const relative of ["python", "cache", "cache/uv"]) {
      const directory = path.join(runtimeRoot, ...relative.split("/"));
      await fs.mkdir(directory, { recursive: true, mode: 0o700 });
      if (!(await requireRealDirectory(directory, relative))) {
        throw new Error(`Office runtime ${relative} was not created`);
      }
    }
    await fs.mkdir(stagingRoot, { mode: 0o700 });

    // Download and verify the pinned uv archive, trying the preferred source
    // first and the other one once after a transport failure.
    const pairs = [
      { source: "official", url: urls.official },
      { source: "mirror", url: urls.mirror },
    ];
    if (state.preferMirror) pairs.reverse();
    if (pairs[0].url === pairs[1].url) pairs.length = 1;
    let archive = null;
    let lastDownloadError = null;
    for (let index = 0; index < pairs.length; index += 1) {
      const candidate = pairs[index];
      options.signal?.throwIfAborted?.();
      try {
        archive = await downloadArchive(candidate.url, artifact, {
          signal: options.signal,
          downloadTimeoutMs,
          fetch: fetchImpl,
          allowInsecureHttp,
        });
        state.preferMirror = candidate.source === "mirror";
        break;
      } catch (error) {
        if (error instanceof IntegrityError) throw error;
        if (options.signal?.aborted) throw error;
        lastDownloadError = error;
        if (index === 0 && pairs.length > 1) {
          const fallback = pairs[1];
          log(
            `office runtime: the ${candidate.source} uv download failed (${cleanError(error)}); retrying with the ${fallback.source} source`,
          );
          state.preferMirror = fallback.source === "mirror";
        }
      }
    }
    if (archive === null) {
      throw new Error(`Office runtime uv download failed: ${cleanError(lastDownloadError)}`);
    }
    options.signal?.throwIfAborted?.();

    const uvBinary = extractUvBinary(archive, artifact);
    const stagedBin = path.join(stagingRoot, "bin");
    await fs.mkdir(stagedBin, { mode: 0o700 });
    const stagedUv = path.join(stagedBin, binaryName);
    await fs.writeFile(stagedUv, uvBinary, { mode: 0o755 });
    if (platform !== "win32") await fs.chmod(stagedUv, 0o755);
    await fs.writeFile(
      path.join(stagedBin, "SHA256SUMS"),
      `${sha256Hex(uvBinary)}  ${binaryName}\n`,
      { mode: 0o600 },
    );

    const stagedOffice = path.join(stagingRoot, "office");
    const stagedPython = path.join(stagedOffice, ...relPath.split("/"));
    /**
     * @param {string} label
     * @param {string} command
     * @param {string[]} args
     * @param {{ timeoutMs: number, resetOffice?: boolean, smoke?: boolean }} stepOptions
     */
    const runStep = async (label, command, args, stepOptions) => {
      const { timeoutMs, resetOffice = false, smoke = false } = stepOptions;
      const modes = state.preferMirror ? ["mirror", "official"] : ["official", "mirror"];
      let lastError = null;
      for (let index = 0; index < modes.length; index += 1) {
        const mode = modes[index];
        if (resetOffice) await fs.rm(stagedOffice, { recursive: true, force: true });
        const commandEnv = buildUvEnvironment(baseEnv, {
          runtimeRoot,
          manifest,
          mirror: mode === "mirror",
        });
        try {
          options.signal?.throwIfAborted?.();
          await runCommand(command, args, {
            env: commandEnv,
            cwd: stagingRoot,
            timeoutMs,
            signal: options.signal,
          });
          state.preferMirror = mode === "mirror";
          return;
        } catch (error) {
          lastError = error;
          if (options.signal?.aborted) throw error;
          if (smoke || index === modes.length - 1) break;
          const next = modes[index + 1];
          log(
            `office runtime: ${label} led with the ${mode === "mirror" ? "domestic mirror" : "official source"} and failed (${cleanError(error)}); retrying once with the ${next === "mirror" ? "domestic mirror" : "official source"}`,
          );
          state.preferMirror = next === "mirror";
        }
      }
      throw new Error(`Office runtime ${label} failed: ${cleanError(lastError)}`);
    };

    await runStep("uv venv", stagedUv, venvArgs(pythonVersion, stagedOffice), {
      timeoutMs: commandTimeoutMs,
      resetOffice: true,
    });
    if (!(await regularFileExists(stagedPython))) {
      throw new Error(`Office runtime uv venv did not create ${relPath}`);
    }
    await runStep("uv pip install", stagedUv, pipInstallArgs(stagedPython, manifest.packages), {
      timeoutMs: commandTimeoutMs,
    });
    if (!(await regularFileExists(stagedPython))) {
      throw new Error(`Office runtime Python is missing at ${relPath}`);
    }
    const siteDir = path.join(
      stagedOffice,
      ...sitePackagesRelative(pythonVersion, platform).split("/"),
    );
    let siteStat;
    try {
      siteStat = await fs.lstat(siteDir);
    } catch {
      throw new Error("Office runtime virtual environment has no site-packages directory");
    }
    if (!siteStat.isDirectory()) {
      throw new Error("Office runtime virtual environment has no site-packages directory");
    }
    await fs.writeFile(path.join(siteDir, "sitecustomize.py"), sitecustomizeSource(), {
      mode: 0o600,
    });

    await runStep("smoke test", stagedPython, smokeImportArgs(), {
      timeoutMs: smokeTimeoutMs,
      smoke: true,
    });

    const now = typeof options.now === "function" ? options.now() : (options.now ?? Date.now());
    const verifiedAt = new Date(now).toISOString();
    const receipt = {
      schemaVersion: 1,
      manifestDigest: digest,
      pythonRelPath: relPath,
      packages: manifest.packages.map(({ name, version }) => ({ name, version })),
      verifiedAt,
    };
    await fs.writeFile(
      path.join(stagedOffice, "runtime-receipt.json"),
      `${JSON.stringify(receipt, null, 2)}\n`,
      { mode: 0o600 },
    );

    options.signal?.throwIfAborted?.();
    await publishInstall(runtimeRoot, stagingRoot, rename, log);
    return { changed: true };
  } catch (error) {
    preserveStaging = /** @type {OfficeErrorLike} */ (error)?.preserveStaging === true;
    if (preserveStaging) log("office runtime staging kept for recovery:", stagingRoot);
    throw error;
  } finally {
    if (!preserveStaging) {
      try {
        await fs.rm(stagingRoot, { recursive: true, force: true, maxRetries: 5 });
      } catch (error) {
        log("could not clean office runtime staging directory:", cleanError(error));
      }
    }
  }
}

module.exports = {
  MANIFEST,
  MAX_REDIRECTS,
  RUNTIME_ROOT_ENV,
  SMOKE_IMPORT,
  ensureOfficeRuntime,
  supportsOfficeRuntime,
  validateManifest,
  parseManifest,
  manifestDigest,
  resolveRuntimeRoot,
  machineHome,
  resolveUvDownloadUrls,
  validateDownloadUrl,
  expandMirrorTemplate,
  expandMirrorValue,
  extractUvBinary,
  validateArchiveMember,
  buildUvEnvironment,
  prefersMirror,
  venvArgs,
  pipInstallArgs,
  smokeImportArgs,
  sitecustomizeSource,
  uvBinaryName,
  pythonRelPathFor,
  sitePackagesRelative,
};
