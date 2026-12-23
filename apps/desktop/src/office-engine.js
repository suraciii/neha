// Install the managed Office document engine for Local Computer: the pinned
// `@deepseek-ai/libreoffice-kit` platform package, a prebuilt LibreOfficeKit
// (`dsoffice`) tree the `document_*` tools run on a Local Desktop.
//
// Everything lives under `<runtimeRoot>/office-engine/`, the same
// `<machineHome>/.neha/runtime/` tree as the managed office runtime and never
// inside NEHA_HOME, NEHA_COMPUTER_HOME, or the app's userData directory:
//   bin/dsoffice(.exe), program/, sources/, licenses/   the package contents
//   engine-receipt.json
//
// The ~100 MiB archive is streamed to a staging file while its SHA-256 and
// SHA-512 are computed and verified against the bundled manifest (exact size,
// SHA-256, and npm integrity) before the system `tar` even lists it. Every
// member is validated before extraction, the package's own `prebuilds.json`
// is then re-hashed file by file, and the verified tree is published with one
// atomic directory rename. A failed run removes its staging directory and
// leaves an existing good engine alone.
const { execFile } = require("node:child_process");
const { createHash, randomUUID } = require("node:crypto");
const { createReadStream, createWriteStream } = require("node:fs");
const fs = require("node:fs/promises");
const path = require("node:path");
const { pipeline } = require("node:stream/promises");
const { setTimeout: delay } = require("node:timers/promises");
const { promisify } = require("node:util");
const { tarPath } = require("./agent-desktop");
const {
  manifestDigest,
  machineHome,
  prefersMirror,
  resolveRuntimeRoot,
  validateDownloadUrl,
} = require("./office-runtime");

const MANIFEST = "manifest-v1.json";
/** A mirror of the engine packages: a template with `{name}`/`{archive}`, the exact archive URL, or a registry base. */
const MIRROR_ENV = "NEHA_OFFICE_ENGINE_MIRROR";
const KIT_NAME = "@deepseek-ai/libreoffice-kit";
const ENGINE_DIR = "office-engine";
const RECEIPT_FILE = "engine-receipt.json";
const PREBUILDS_FILE = "prebuilds.json";
const PACKAGE_JSON_FILE = "package.json";
/** npm packs a package tarball under one `package/` directory. */
const TOP_LEVEL = "package";
const MAX_ARCHIVE = 256 * 1024 * 1024;
const MAX_PREBUILDS = 2 * 1024 * 1024;
const MAX_RECEIPT = 64 * 1024;
const MAX_TAR_LISTING = 16 * 1024 * 1024;
// A 100 MiB download gets a generous overall budget; the stall watchdog is
// what turns a dead mirror into a retry instead of a half-hour wait.
const DOWNLOAD_TIMEOUT_MS = 30 * 60_000;
const STALL_TIMEOUT_MS = 60_000;
const TAR_TIMEOUT_MS = 10 * 60_000;
const REDIRECT_STATUSES = new Set([301, 302, 303, 307, 308]);
const MAX_REDIRECTS = 20;
const SHA256 = /^[a-f0-9]{64}$/;
const INTEGRITY = /^sha512-[A-Za-z0-9+/]{86}==$/;
const PLATFORMS = [
  "win32-x64",
  "win32-arm64",
  "darwin-arm64",
  "darwin-x64",
  "linux-x64",
  "linux-arm64",
];
/** @type {Record<string, string[]>} */
const SUPPORTED = {
  win32: ["x64", "arm64"],
  darwin: ["arm64", "x64"],
  linux: ["x64", "arm64"],
};

/** @typedef {{ package: string, platform: string, archive: string, url: string, size: number, sha256: string, integrity: string, executable: string }} OfficeEngineArtifact */
/** @typedef {{ schemaVersion: 1, kit: { name: string, version: string, license: string, repository: string }, engine: { version: string, license: string, mirrorTemplate: string, artifacts: Record<string, OfficeEngineArtifact> } }} OfficeEngineManifest */
/**
 * `changed: true` when a new engine was published; `changed: false, ready: true`
 * on the idempotent fast path; `changed: false, skipped: true` when disabled by
 * `NEHA_OFFICE_RUNTIME=0` or on an unsupported host.
 * @typedef {{ changed: boolean, skipped?: boolean, ready?: boolean }} OfficeEngineResult */
/**
 * @typedef {{ manifestPath?: string, env?: NodeJS.ProcessEnv, platform?: string, arch?: string, home?: string, runtimeRoot?: string, locale?: string, timeZone?: string, signal?: AbortSignal, log?: (...args: unknown[]) => void, now?: (() => number) | number, fetch?: typeof fetch, url?: string, mirror?: string, allowInsecureHttp?: boolean, rename?: typeof fs.rename, tar?: string, downloadTimeoutMs?: number, stallTimeoutMs?: number, tarTimeoutMs?: number }} OfficeEngineOptions
 * @typedef {{ name?: string, message?: string, code?: string | number, stderr?: unknown, preserveStaging?: boolean }} EngineErrorLike
 * @typedef {{ schemaVersion: number, version?: unknown, platform?: unknown, status?: unknown, engine?: unknown, files?: unknown }} PrebuildsLike
 */

class DownloadError extends Error {}
class IntegrityError extends Error {}

/** @param {string} [platform] @param {string} [arch] */
function supportsOfficeEngine(platform = process.platform, arch = process.arch) {
  return Array.isArray(SUPPORTED[platform]) && SUPPORTED[platform].includes(arch);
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
 * @returns {value is string}
 */
function isVersion(value) {
  return typeof value === "string" && /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(value);
}

/**
 * @param {unknown} value
 * @returns {value is string}
 */
function isSafeRelative(value) {
  if (typeof value !== "string" || value.length === 0 || value.length > 4096) return false;
  if (value.startsWith("/") || value.endsWith("/") || value.includes("\\")) return false;
  // biome-ignore lint/suspicious/noControlCharactersInRegex: C0 control characters are the boundary this path validator rejects.
  if (/[\x00-\x1f\x7f]/.test(value)) return false;
  return value.split("/").every((part) => part !== "" && part !== "." && part !== "..");
}

/**
 * @param {unknown} value
 * @param {string} label
 * @returns {string}
 */
function checkedRelative(value, label) {
  if (!isSafeRelative(value)) throw new Error(`Invalid ${label}`);
  return value;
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
 * @param {unknown} error
 */
function cleanError(error) {
  const failure = /** @type {EngineErrorLike} */ (error);
  const message =
    failure && typeof failure.message === "string" ? failure.message.trim() : String(error);
  const oneLine = message.split(/\r?\n/)[0] || "unknown error";
  return oneLine.length > 300 ? `${oneLine.slice(0, 297)}...` : oneLine;
}

/**
 * A positive override or the default timeout.
 * @param {number | undefined} value
 * @param {number} fallback
 */
function positiveOr(value, fallback) {
  return Number.isFinite(value) && /** @type {number} */ (value) > 0
    ? /** @type {number} */ (value)
    : fallback;
}

/**
 * @param {string} platformKey
 */
function executableFor(platformKey) {
  return platformKey.startsWith("win32-") ? "bin/dsoffice.exe" : "bin/dsoffice";
}

/**
 * Splits a scoped npm package name into the parts a mirror template expands.
 * @param {OfficeEngineArtifact} artifact
 * @param {string} engineVersion
 */
function packageParts(artifact, engineVersion) {
  const scope = artifact.package.slice(0, artifact.package.indexOf("/"));
  return {
    scope,
    name: artifact.package.slice(scope.length + 1),
    version: engineVersion,
    archive: artifact.archive,
  };
}

/**
 * @param {string} template
 * @param {{ scope: string, name: string, version: string, archive: string }} parts
 */
function expandMirrorTemplate(template, parts) {
  return template
    .split("{scope}")
    .join(parts.scope)
    .split("{name}")
    .join(parts.name)
    .split("{version}")
    .join(parts.version)
    .split("{archive}")
    .join(parts.archive);
}

/**
 * Expands an explicit mirror: a template, the exact archive URL, or a registry
 * base directory that follows npm's `@scope/name/-/archive` layout.
 * @param {string} value
 * @param {OfficeEngineArtifact} artifact
 * @param {string} engineVersion
 */
function expandMirrorValue(value, artifact, engineVersion) {
  const trimmed = value.trim();
  if (/[{}]/.test(trimmed)) {
    const expanded = expandMirrorTemplate(trimmed, packageParts(artifact, engineVersion));
    if (/[{}]/.test(expanded)) throw new Error("Invalid office engine mirror template");
    return expanded;
  }
  let url;
  try {
    url = new URL(trimmed);
  } catch {
    throw new Error("Invalid office engine mirror URL");
  }
  if (url.pathname.endsWith(`/${artifact.archive}`)) return url.href;
  return `${trimmed.replace(/\/+$/, "")}/${artifact.package}/-/${artifact.archive}`;
}

/**
 * @param {unknown} manifest
 * @returns {OfficeEngineManifest}
 */
function validateManifest(manifest) {
  if (!isObject(manifest) || manifest.schemaVersion !== 1) {
    throw new Error("Invalid office engine manifest");
  }
  const kit = manifest.kit;
  if (!isObject(kit) || kit.name !== KIT_NAME) {
    throw new Error("Invalid office engine manifest kit");
  }
  if (!isVersion(kit.version) || typeof kit.license !== "string" || kit.license === "") {
    throw new Error("Invalid office engine manifest kit");
  }
  parseHttpsUrl(kit.repository, "office engine manifest repository");
  const engine = manifest.engine;
  if (!isObject(engine) || !isVersion(engine.version)) {
    throw new Error("Invalid office engine manifest engine version");
  }
  if (typeof engine.license !== "string" || engine.license === "") {
    throw new Error("Invalid office engine manifest engine license");
  }
  if (
    typeof engine.mirrorTemplate !== "string" ||
    !engine.mirrorTemplate.includes("{name}") ||
    !engine.mirrorTemplate.includes("{archive}")
  ) {
    throw new Error("Invalid office engine manifest mirror template");
  }
  parseHttpsUrl(
    expandMirrorTemplate(engine.mirrorTemplate, {
      scope: "@probe",
      name: "probe",
      version: engine.version,
      archive: "probe.tgz",
    }),
    "office engine manifest mirror template",
  );
  if (!isObject(engine.artifacts)) throw new Error("Invalid office engine manifest artifacts");
  const keys = Object.keys(engine.artifacts).sort();
  if (
    keys.length !== PLATFORMS.length ||
    keys.some((key, index) => key !== [...PLATFORMS].sort()[index])
  ) {
    throw new Error("Invalid office engine manifest platforms");
  }
  const scope = KIT_NAME.slice(0, KIT_NAME.indexOf("/"));
  /** @type {Record<string, OfficeEngineArtifact>} */
  const artifacts = {};
  for (const platformKey of PLATFORMS) {
    const artifact = engine.artifacts[platformKey];
    if (!isObject(artifact)) {
      throw new Error(`Invalid office engine manifest artifact: ${platformKey}`);
    }
    const [packageScope, packageName, ...rest] =
      typeof artifact.package === "string" ? artifact.package.split("/") : [];
    if (
      packageScope !== scope ||
      typeof packageName !== "string" ||
      !/^libreoffice-kit-[a-z0-9-]+$/.test(packageName) ||
      rest.length > 0
    ) {
      throw new Error(`Invalid office engine manifest package: ${platformKey}`);
    }
    if (artifact.archive !== `${packageName}-${engine.version}.tgz`) {
      throw new Error(`Invalid office engine manifest archive: ${platformKey}`);
    }
    const url = parseHttpsUrl(artifact.url, `office engine manifest URL: ${platformKey}`);
    if (url.pathname !== `/${artifact.package}/-/${artifact.archive}`) {
      throw new Error(`Invalid office engine manifest URL: ${platformKey}`);
    }
    // The prebuilds platform may extend the manifest key with an ABI suffix
    // (`linux-x64` -> `linux-x64-glibc`) and is compared exactly at install.
    if (
      typeof artifact.platform !== "string" ||
      artifact.platform.length > 64 ||
      !/^[a-z0-9-]+$/.test(artifact.platform) ||
      (artifact.platform !== platformKey && !artifact.platform.startsWith(`${platformKey}-`))
    ) {
      throw new Error(`Invalid office engine manifest platform: ${platformKey}`);
    }
    if (artifact.executable !== executableFor(platformKey)) {
      throw new Error(`Invalid office engine manifest executable: ${platformKey}`);
    }
    if (typeof artifact.sha256 !== "string" || !SHA256.test(artifact.sha256)) {
      throw new Error(`Invalid office engine manifest sha256: ${platformKey}`);
    }
    if (typeof artifact.integrity !== "string" || !INTEGRITY.test(artifact.integrity)) {
      throw new Error(`Invalid office engine manifest integrity: ${platformKey}`);
    }
    if (!Number.isSafeInteger(artifact.size) || artifact.size <= 0 || artifact.size > MAX_ARCHIVE) {
      throw new Error(`Invalid office engine manifest size: ${platformKey}`);
    }
    artifacts[platformKey] = {
      package: artifact.package,
      platform: artifact.platform,
      archive: artifact.archive,
      url: url.href,
      size: artifact.size,
      sha256: artifact.sha256,
      integrity: artifact.integrity,
      executable: artifact.executable,
    };
  }
  return {
    schemaVersion: 1,
    kit: {
      name: kit.name,
      version: kit.version,
      license: kit.license,
      repository: kit.repository,
    },
    engine: {
      version: engine.version,
      license: engine.license,
      mirrorTemplate: engine.mirrorTemplate,
      artifacts,
    },
  };
}

/**
 * @param {unknown} input
 * @returns {OfficeEngineManifest}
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
      throw new Error("Invalid office engine manifest JSON");
    }
  }
  return validateManifest(value);
}

/**
 * Returns the validated official and mirror URLs for one artifact.
 * @param {OfficeEngineManifest} manifest
 * @param {OfficeEngineArtifact} artifact
 * @param {{ env?: NodeJS.ProcessEnv, url?: string, mirror?: string, allowInsecureHttp?: boolean }} [options]
 */
function resolveEngineDownloadUrls(manifest, artifact, options = {}) {
  const allowInsecureHttp = options.allowInsecureHttp === true;
  const env = options.env ?? process.env;
  const official = validateDownloadUrl(options.url ?? artifact.url, {
    allowInsecureHttp,
    label: "office engine download",
  });
  const configured =
    options.mirror ??
    (typeof env[MIRROR_ENV] === "string" && env[MIRROR_ENV].trim() !== ""
      ? env[MIRROR_ENV]
      : undefined);
  const raw =
    configured === undefined
      ? expandMirrorTemplate(
          manifest.engine.mirrorTemplate,
          packageParts(artifact, manifest.engine.version),
        )
      : expandMirrorValue(configured, artifact, manifest.engine.version);
  const mirror = validateDownloadUrl(raw, { allowInsecureHttp, label: "office engine mirror" });
  return { official, mirror };
}

/**
 * @param {string} target
 */
async function pathKind(target) {
  try {
    return await fs.lstat(target);
  } catch (error) {
    if (/** @type {EngineErrorLike} */ (error)?.code === "ENOENT") return null;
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
 * The directories the engine must never overlap: Neha's hidden stores.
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
    if (/** @type {EngineErrorLike} */ (error)?.code === "ENOENT") return false;
    throw error;
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new Error(`Office engine ${label} must be a real directory, not a link`);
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
      if (/** @type {EngineErrorLike} */ (error)?.code !== "ENOENT") throw error;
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
 * Refuses an engine root that is a link, lies inside (or around) one of
 * Neha's hidden or user-data directories, or is reached through a link.
 * @param {string} engineRoot
 * @param {OfficeEngineOptions} options
 */
async function assertSafeEngineLayout(engineRoot, options) {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const home = path.resolve(machineHome({ env, platform, home: options.home }));
  const canonicalEngine = await canonicalPotentialPath(engineRoot);
  for (const root of protectedRuntimeRoots(env, platform, home)) {
    if (pathWithin(root, engineRoot) || pathWithin(engineRoot, root)) {
      throw new Error("Office engine must stay outside Neha's hidden and user-data directories");
    }
    const canonicalRoot = await canonicalPotentialPath(root);
    if (pathWithin(canonicalRoot, canonicalEngine) || pathWithin(canonicalEngine, canonicalRoot)) {
      throw new Error("Office engine must stay outside Neha's hidden and user-data directories");
    }
  }
  if (pathWithin(home, engineRoot)) {
    let current = home;
    for (const part of path.relative(home, engineRoot).split(path.sep).filter(Boolean)) {
      current = path.join(current, part);
      await requireRealDirectory(current, "path component");
    }
  } else {
    const existing = await nearestExistingPath(engineRoot);
    if (existing.stat.isSymbolicLink() || !existing.stat.isDirectory()) {
      throw new Error("Office engine path must use real directories, not links");
    }
    await requireRealDirectory(engineRoot, "root");
  }
}

/**
 * Parses the package's `prebuilds.json` and checks it against the pinned
 * manifest. The program directory is only ever read from here; its location
 * differs per platform (`program/program` on Linux and Windows, a
 * `.app/Contents/Resources` bundle on macOS) and is never inferred.
 * @param {unknown} value
 * @param {OfficeEngineManifest} manifest
 * @param {OfficeEngineArtifact} artifact
 * @returns {{ programDirectory: string, files: Map<string, string> }}
 */
function parsePrebuilds(value, manifest, artifact) {
  const prebuilds = /** @type {PrebuildsLike} */ (value);
  if (!isObject(prebuilds) || prebuilds.schemaVersion !== 1) {
    throw new Error("Invalid office engine prebuilds manifest");
  }
  if (prebuilds.status !== "built") throw new Error("office engine prebuild is not built");
  if (prebuilds.version !== manifest.engine.version) {
    throw new Error("office engine prebuild version mismatch");
  }
  if (prebuilds.platform !== artifact.platform) {
    throw new Error("office engine prebuild platform mismatch");
  }
  const engine = prebuilds.engine;
  if (
    !isObject(engine) ||
    engine.kind !== "native" ||
    engine.executable !== artifact.executable ||
    (engine.glibcMinimum !== undefined &&
      (typeof engine.glibcMinimum !== "string" || engine.glibcMinimum === ""))
  ) {
    throw new Error("Invalid office engine prebuild engine");
  }
  const programDirectory = checkedRelative(
    engine.programDirectory,
    "office engine program directory",
  );
  if (!isObject(prebuilds.files)) throw new Error("Invalid office engine prebuilds files");
  /** @type {Map<string, string>} */
  const files = new Map();
  for (const [relative, digest] of Object.entries(prebuilds.files)) {
    checkedRelative(relative, "office engine prebuilds file");
    if (typeof digest !== "string" || !SHA256.test(digest) || files.has(relative)) {
      throw new Error(`Invalid office engine prebuilds file digest: ${relative}`);
    }
    files.set(relative, digest);
  }
  if (!files.has(artifact.executable)) {
    throw new Error(`office engine prebuilds do not list ${artifact.executable}`);
  }
  return { programDirectory, files };
}

/**
 * Lists the regular files under `root`; any link or special file is refused.
 * @param {string} root
 * @param {string} [prefix]
 * @returns {Promise<Set<string>>}
 */
async function listFiles(root, prefix = "") {
  const files = new Set();
  for (const name of await fs.readdir(root)) {
    const full = path.join(root, name);
    const stat = await fs.lstat(full);
    const relative = prefix ? `${prefix}/${name}` : name;
    if (stat.isDirectory()) {
      for (const entry of await listFiles(full, relative)) files.add(entry);
    } else if (stat.isFile()) {
      files.add(relative);
    } else {
      throw new Error(`Unsupported office engine package member: ${relative}`);
    }
  }
  return files;
}

/**
 * @param {string} file
 */
async function sha256File(file) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

/**
 * Re-hashes the extracted package against its own `prebuilds.json`.
 * @param {string} packageDir
 * @param {OfficeEngineManifest} manifest
 * @param {OfficeEngineArtifact} artifact
 * @param {string} platform
 * @param {AbortSignal | null | undefined} signal
 * @returns {Promise<{ programDirectory: string }>}
 */
async function verifyPackage(packageDir, manifest, artifact, platform, signal) {
  const files = await listFiles(packageDir);
  const prebuildsPath = path.join(packageDir, PREBUILDS_FILE);
  const prebuildsStat = await pathKind(prebuildsPath);
  if (!prebuildsStat?.isFile() || prebuildsStat.size > MAX_PREBUILDS) {
    throw new Error("Invalid office engine prebuilds manifest");
  }
  let prebuilds;
  try {
    prebuilds = JSON.parse(await fs.readFile(prebuildsPath, "utf8"));
  } catch {
    throw new Error("Invalid office engine prebuilds manifest");
  }
  const { programDirectory, files: listed } = parsePrebuilds(prebuilds, manifest, artifact);
  // The package holds exactly what it says: nothing unlisted besides its two
  // manifests, and every listed file present.
  for (const relative of files) {
    if (relative !== PREBUILDS_FILE && relative !== PACKAGE_JSON_FILE && !listed.has(relative)) {
      throw new Error(`Unexpected office engine package member: ${relative}`);
    }
  }
  for (const relative of listed.keys()) {
    if (!files.has(relative)) throw new Error(`Missing office engine package member: ${relative}`);
  }
  const programStat = await pathKind(path.join(packageDir, ...programDirectory.split("/")));
  if (!programStat?.isDirectory()) throw new Error("office engine program directory is missing");
  const executable = await pathKind(path.join(packageDir, ...artifact.executable.split("/")));
  if (!executable?.isFile())
    throw new Error(`Missing office engine executable: ${artifact.executable}`);
  if (platform !== "win32" && (executable.mode & 0o111) === 0) {
    throw new Error(`office engine executable is not executable: ${artifact.executable}`);
  }
  let index = 0;
  for (const [relative, expected] of listed) {
    if (index % 32 === 0) signal?.throwIfAborted?.();
    index += 1;
    const actual = await sha256File(path.join(packageDir, ...relative.split("/")));
    if (actual !== expected)
      throw new Error(`Checksum mismatch for office engine file: ${relative}`);
  }
  return { programDirectory };
}

/**
 * @param {unknown} members
 */
function validateMembers(members) {
  if (!Array.isArray(members) || members.length === 0) {
    throw new Error("office engine archive is empty");
  }
  const seen = new Set();
  for (const member of members) {
    if (!isObject(member) || typeof member.name !== "string") {
      throw new Error("Unsafe office engine archive member");
    }
    const { name, type } = member;
    // `-` is a regular file and `d` a directory; links (`l`, `h`) and special
    // files never reach the disk.
    if (type !== "-" && type !== "d") {
      throw new Error(`Unsupported office engine archive member type: ${name}`);
    }
    const body = name.endsWith("/") ? name.slice(0, -1) : name;
    const relative = checkedRelative(body, `office engine archive member: ${name}`);
    if (relative !== TOP_LEVEL && !relative.startsWith(`${TOP_LEVEL}/`)) {
      throw new Error(`Unexpected office engine archive top-level member: ${name}`);
    }
    if (seen.has(relative)) throw new Error(`Duplicate office engine archive member: ${relative}`);
    seen.add(relative);
  }
}

/**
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
      label: "office engine download redirect",
    });
  }
}

/**
 * Maps a failed stream to what the caller acts on: a cancellation propagates
 * unchanged, a deadline or stall becomes a transport failure (so the other
 * source is tried), and an integrity verdict is final.
 * @param {unknown} error
 * @param {{ caller?: AbortSignal | null, deadline: AbortSignal, stall: AbortSignal }} signals
 */
function downloadFailure(error, { caller, deadline, stall }) {
  if (error instanceof IntegrityError || error instanceof DownloadError) return error;
  if (caller?.aborted) {
    // When the caller aborts after headers arrive, both `fetch` and `pipeline`
    // react to the composite signal and Node may surface an AggregateError;
    // unwrap to AbortError so callers see a clean cancellation.
    if (error instanceof AggregateError) {
      return (
        error.errors.find((entry) => entry instanceof Error && entry.name === "AbortError") ??
        caller.reason ??
        error
      );
    }
    return error;
  }
  const failure = /** @type {EngineErrorLike} */ (error);
  if (deadline.aborted || stall.aborted) return new DownloadError("timed out");
  if (failure?.name === "AbortError" || failure?.name === "TimeoutError") {
    return new DownloadError("timed out");
  }
  return new DownloadError(cleanError(error));
}

/**
 * Streams one archive URL to `target` while hashing it, then verifies the
 * exact size, SHA-256, and npm integrity against the pinned artifact. The
 * caller's signal, the overall deadline, and the stall watchdog all abort the
 * stream; the file is never held in memory.
 * @param {string} url
 * @param {OfficeEngineArtifact} artifact
 * @param {string} target
 * @param {{ signal?: AbortSignal | null, downloadTimeoutMs: number, stallTimeoutMs: number, fetch: typeof fetch, allowInsecureHttp?: boolean }} options
 */
async function downloadArchive(url, artifact, target, options) {
  const deadline = AbortSignal.timeout(options.downloadTimeoutMs);
  const stall = new AbortController();
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let stallTimer;
  const touch = () => {
    clearTimeout(stallTimer);
    stallTimer = setTimeout(() => stall.abort(), options.stallTimeoutMs);
  };
  touch();
  const signals = [deadline, stall.signal];
  if (options.signal) signals.push(options.signal);
  const signal = AbortSignal.any(signals);
  try {
    /** @type {Response} */
    let response;
    try {
      ({ response } = await fetchThroughRedirects(url, {
        signal,
        fetch: options.fetch,
        allowInsecureHttp: options.allowInsecureHttp === true,
      }));
    } catch (error) {
      throw downloadFailure(error, { caller: options.signal, deadline, stall: stall.signal });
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
        options.allowInsecureHttp === true &&
        finalUrl.protocol === "http:" &&
        ["localhost", "127.0.0.1", "[::1]", "::1"].includes(finalUrl.hostname);
      if (finalUrl.protocol !== "https:" && !allowedHttp) {
        await response.body?.cancel?.().catch(() => {});
        throw new DownloadError("office engine download redirected to a non-https URL");
      }
    }
    const hash256 = createHash("sha256");
    const hash512 = createHash("sha512");
    let size = 0;
    try {
      await pipeline(
        response.body,
        async function* (chunks) {
          for await (const chunk of chunks) {
            touch();
            size += chunk.length;
            if (size > artifact.size) {
              throw new IntegrityError(
                `office engine archive is too large (limit ${artifact.size} bytes)`,
              );
            }
            hash256.update(chunk);
            hash512.update(chunk);
            yield chunk;
          }
        },
        createWriteStream(target, { flags: "wx", mode: 0o600 }),
        { signal },
      );
    } catch (error) {
      throw downloadFailure(error, { caller: options.signal, deadline, stall: stall.signal });
    }
    if (size !== artifact.size) {
      throw new IntegrityError(`office engine archive size mismatch for ${artifact.archive}`);
    }
    if (hash256.digest("hex") !== artifact.sha256) {
      throw new IntegrityError(`Checksum mismatch for ${artifact.archive}`);
    }
    if (`sha512-${hash512.digest("base64")}` !== artifact.integrity) {
      throw new IntegrityError(`Integrity mismatch for ${artifact.archive}`);
    }
  } finally {
    clearTimeout(stallTimer);
  }
}

/**
 * Lists or extracts the archive with the system `tar`.
 * @param {string} tar
 * @param {string[]} args
 * @param {{ signal?: AbortSignal | null, timeoutMs: number }} options
 */
async function runTar(tar, args, { signal, timeoutMs }) {
  const deadline = AbortSignal.timeout(timeoutMs);
  const runSignal = signal ? AbortSignal.any([signal, deadline]) : deadline;
  try {
    const { stdout } = await promisify(execFile)(tar, args, {
      encoding: "utf8",
      maxBuffer: MAX_TAR_LISTING,
      windowsHide: true,
      signal: runSignal,
    });
    return stdout;
  } catch (error) {
    if (signal?.aborted) throw error;
    const failure = /** @type {EngineErrorLike} */ (error);
    if (failure?.name === "AbortError" || failure?.name === "TimeoutError") {
      throw new Error(`office engine archive step timed out after ${timeoutMs} ms`);
    }
    const stderr = typeof failure?.stderr === "string" ? failure.stderr.trim() : "";
    const detail = stderr
      ? cleanError({ message: stderr.split(/\r?\n/).filter(Boolean).slice(-2).join(" | ") })
      : "";
    const reason =
      typeof failure?.code === "string" && !Number.isInteger(failure.code)
        ? `failed to start (${failure.code})`
        : "failed";
    throw new Error(`office engine archive step ${reason}${detail ? `: ${detail}` : ""}`);
  }
}

/**
 * Names come from `-tz` so spaces in a member name survive; types are the
 * first character of the matching `-tv` line for both GNU tar and bsdtar.
 * @param {string} tar
 * @param {string} tarball
 * @param {{ signal?: AbortSignal | null, timeoutMs: number }} options
 */
async function listMembers(tar, tarball, options) {
  const names = (await runTar(tar, ["-tzf", tarball], options))
    .split(/\r?\n/)
    .filter((line) => line.length > 0);
  const lines = (await runTar(tar, ["-tvzf", tarball], options))
    .split(/\r?\n/)
    .filter((line) => line.length > 0);
  if (lines.length !== names.length) {
    throw new Error("office engine archive listing is inconsistent");
  }
  return names.map((name, index) => ({ name, type: lines[index][0] }));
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
        !["EPERM", "EBUSY"].includes(String(/** @type {EngineErrorLike} */ (error)?.code)) ||
        attempt >= 5
      )
        throw error;
      await delay(40 * 2 ** attempt);
    }
  }
}

/**
 * Restores the owner's access to every directory under `directory`, top
 * down, so a member with a broken directory mode cannot keep its staging
 * directory from being removed. Links are never followed.
 * @param {string} directory
 */
async function openDirectories(directory) {
  const stat = await pathKind(directory);
  if (!stat?.isDirectory()) return;
  if ((stat.mode & 0o700) !== 0o700) {
    try {
      await fs.chmod(directory, 0o700);
    } catch (error) {
      if (/** @type {EngineErrorLike} */ (error)?.code === "ENOENT") return;
      throw error;
    }
  }
  let entries;
  try {
    entries = await fs.readdir(directory, { withFileTypes: true });
  } catch (error) {
    if (/** @type {EngineErrorLike} */ (error)?.code === "ENOENT") return;
    throw error;
  }
  for (const entry of entries) {
    if (entry.isDirectory()) {
      await openDirectories(path.join(directory, entry.name));
    }
  }
}

/**
 * Removes a staging directory. On POSIX, directory permissions are opened
 * before `fs.rm` starts: Node's recursive `fs.rm` fans out removals with
 * `Promise.all`, so letting it fail on an untraversable directory first can
 * leave sibling libuv deletions racing a follow-up `openDirectories` walk.
 * @param {string} directory
 * @param {(message: string, detail?: string) => void} log
 */
async function removeStaging(directory, log) {
  try {
    if (process.platform !== "win32") await openDirectories(directory);
    await fs.rm(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  } catch (error) {
    log("could not clean office engine staging directory:", cleanError(error));
  }
}

/**
 * Swaps the staged package with the live engine root with two renames. A
 * failed publish puts the previous engine back; if even that fails, the
 * staging directory is kept for recovery.
 * @param {string} engineRoot
 * @param {string} stage
 * @param {string} previous
 * @param {(from: string, to: string) => Promise<void>} rename
 * @param {(message: string, detail?: string) => void} log
 */
async function publishEngine(engineRoot, stage, previous, rename, log) {
  let movedPrevious = false;
  try {
    try {
      await renameSoon(rename, engineRoot, previous);
      movedPrevious = true;
    } catch (error) {
      if (/** @type {EngineErrorLike} */ (error)?.code !== "ENOENT") throw error;
    }
    await renameSoon(rename, stage, engineRoot);
  } catch (error) {
    if (movedPrevious) {
      try {
        await renameSoon(rename, previous, engineRoot);
        movedPrevious = false;
      } catch (restoreError) {
        /** @type {EngineErrorLike} */ (error).preserveStaging = true;
        log("could not restore the previous office engine:", cleanError(restoreError));
      }
    }
    throw error;
  }
}

/**
 * The fast path trusts a receipt written for this exact manifest as long as
 * the executable it names is a regular, executable file and the program
 * directory is present; it never re-hashes the tree.
 * @param {string} engineRoot
 * @param {string} digest
 * @param {string} platform
 * @param {OfficeEngineArtifact} artifact
 */
async function fastPathReady(engineRoot, digest, platform, artifact) {
  const receiptFile = path.join(engineRoot, RECEIPT_FILE);
  const receiptStat = await pathKind(receiptFile);
  if (!receiptStat?.isFile() || receiptStat.size > MAX_RECEIPT) return false;
  let receipt;
  try {
    receipt = JSON.parse(await fs.readFile(receiptFile, "utf8"));
  } catch {
    return false;
  }
  if (
    !isObject(receipt) ||
    receipt.schemaVersion !== 1 ||
    receipt.manifestDigest !== digest ||
    receipt.executableRelPath !== artifact.executable ||
    !isSafeRelative(receipt.programDirectoryRelPath)
  ) {
    return false;
  }
  const prebuilds = await pathKind(path.join(engineRoot, PREBUILDS_FILE));
  if (!prebuilds?.isFile() || prebuilds.size > MAX_PREBUILDS) return false;
  const executable = await pathKind(path.join(engineRoot, ...artifact.executable.split("/")));
  if (!executable?.isFile()) return false;
  if (platform !== "win32" && (executable.mode & 0o111) === 0) return false;
  const programDirectory = await pathKind(
    path.join(engineRoot, ...receipt.programDirectoryRelPath.split("/")),
  );
  if (programDirectory?.isDirectory() !== true) return false;
  // The fast path does not re-hash the tree, but every path it trusts must
  // still resolve inside the verified engine root; a swapped symlink must not
  // let a stale receipt vouch for a file outside it.
  let engineReal;
  let executableReal;
  let programReal;
  try {
    [engineReal, executableReal, programReal] = await Promise.all([
      fs.realpath(engineRoot),
      fs.realpath(path.join(engineRoot, ...artifact.executable.split("/"))),
      fs.realpath(path.join(engineRoot, ...receipt.programDirectoryRelPath.split("/"))),
    ]);
  } catch {
    return false;
  }
  /**
   * @param {string} parent
   * @param {string} child
   */
  const within = (parent, child) => child === parent || child.startsWith(`${parent}${path.sep}`);
  return within(engineReal, executableReal) && within(engineReal, programReal);
}

/**
 * Ensures the managed Office document engine is installed and verified.
 *
 * Resolves `{ changed: true }` when a new engine was published, `{ changed:
 * false, ready: true }` on the idempotent fast path, and `{ changed: false,
 * skipped: true }` when disabled by `NEHA_OFFICE_RUNTIME=0` or on an
 * unsupported host. A failed install rejects and leaves an existing engine
 * alone.
 * @param {OfficeEngineOptions} [options]
 * @returns {Promise<OfficeEngineResult>}
 */
async function ensureOfficeEngine(options = {}) {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  if (String(env.NEHA_OFFICE_RUNTIME ?? "").trim() === "0") {
    return { changed: false, skipped: true };
  }
  if (!supportsOfficeEngine(platform, arch)) return { changed: false, skipped: true };
  if (options.signal?.aborted) throw new Error("office engine install was cancelled");
  const runtimeRoot = resolveRuntimeRoot({ ...options, env, platform });
  const engineRoot = path.join(runtimeRoot, ENGINE_DIR);
  await assertSafeEngineLayout(engineRoot, { ...options, env, platform });
  const manifestPath =
    options.manifestPath ??
    path.join(__dirname, "..", "..", "..", "eng", "office-engine", MANIFEST);
  const manifestBytes = await fs.readFile(manifestPath);
  const manifest = parseManifest(manifestBytes);
  const digest = manifestDigest(manifestBytes);
  const artifact = manifest.engine.artifacts[`${platform}-${arch}`];
  if (!artifact) throw new Error(`No office engine artifact for ${platform}-${arch}`);
  if (await fastPathReady(engineRoot, digest, platform, artifact)) {
    return { changed: false, ready: true };
  }
  const log = typeof options.log === "function" ? options.log : () => {};
  const fetchImpl = options.fetch ?? globalThis.fetch;
  if (typeof fetchImpl !== "function") throw new Error("Office engine downloads need fetch");
  const rename = options.rename ?? fs.rename;
  const tar = options.tar ?? tarPath(/** @type {NodeJS.Platform} */ (platform), env);
  const urls = resolveEngineDownloadUrls(manifest, artifact, {
    env,
    url: options.url,
    mirror: options.mirror,
    allowInsecureHttp: options.allowInsecureHttp === true,
  });
  const explicitMirror = typeof env[MIRROR_ENV] === "string" && env[MIRROR_ENV].trim() !== "";
  const preferMirror =
    explicitMirror || prefersMirror({ env, locale: options.locale, timeZone: options.timeZone });
  const stagingRoot = path.join(runtimeRoot, `.staging-engine-${randomUUID()}`);
  let preserveStaging = false;
  try {
    await fs.mkdir(runtimeRoot, { recursive: true, mode: 0o700 });
    if (!(await requireRealDirectory(runtimeRoot, "runtime"))) {
      throw new Error("Office engine runtime root was not created");
    }
    await fs.mkdir(stagingRoot, { mode: 0o700 });
    const tarball = path.join(stagingRoot, artifact.archive);

    // Download and verify the pinned archive, trying the preferred source
    // first and the other one once after a transport failure.
    const pairs = [
      { source: "official", url: urls.official },
      { source: "mirror", url: urls.mirror },
    ];
    if (preferMirror) pairs.reverse();
    if (pairs[0].url === pairs[1].url) pairs.length = 1;
    let lastDownloadError = null;
    let downloaded = false;
    for (let index = 0; index < pairs.length && !downloaded; index += 1) {
      const candidate = pairs[index];
      options.signal?.throwIfAborted?.();
      await fs.rm(tarball, { force: true, maxRetries: 5, retryDelay: 50 });
      try {
        await downloadArchive(candidate.url, artifact, tarball, {
          signal: options.signal,
          downloadTimeoutMs: positiveOr(options.downloadTimeoutMs, DOWNLOAD_TIMEOUT_MS),
          stallTimeoutMs: positiveOr(options.stallTimeoutMs, STALL_TIMEOUT_MS),
          fetch: fetchImpl,
          allowInsecureHttp: options.allowInsecureHttp === true,
        });
        downloaded = true;
      } catch (error) {
        if (error instanceof IntegrityError) throw error;
        if (options.signal?.aborted) throw error;
        lastDownloadError = error;
        if (index === 0 && pairs.length > 1) {
          const fallback = pairs[1];
          log(
            `office engine: the ${candidate.source} download failed (${cleanError(error)}); retrying with the ${fallback.source} source`,
          );
        }
      }
    }
    if (!downloaded) {
      throw new Error(`Office engine download failed: ${cleanError(lastDownloadError)}`);
    }
    options.signal?.throwIfAborted?.();

    const tarOptions = {
      signal: options.signal,
      timeoutMs: positiveOr(options.tarTimeoutMs, TAR_TIMEOUT_MS),
    };
    validateMembers(await listMembers(tar, tarball, tarOptions));
    options.signal?.throwIfAborted?.();
    const unpack = path.join(stagingRoot, "unpack");
    await fs.mkdir(unpack, { mode: 0o700 });
    await runTar(tar, ["-xzf", tarball, "-C", unpack], tarOptions);
    options.signal?.throwIfAborted?.();
    await fs.rm(tarball, { force: true, maxRetries: 5, retryDelay: 50 });

    const stage = path.join(unpack, TOP_LEVEL);
    const packageStat = await pathKind(stage);
    if (!packageStat?.isDirectory()) {
      throw new Error(`Missing office engine archive member: ${TOP_LEVEL}/`);
    }
    const { programDirectory } = await verifyPackage(
      stage,
      manifest,
      artifact,
      platform,
      options.signal,
    );
    await fs.chmod(stage, 0o700);

    const now = typeof options.now === "function" ? options.now() : (options.now ?? Date.now());
    const receiptFile = path.join(stage, RECEIPT_FILE);
    await fs.writeFile(
      receiptFile,
      `${JSON.stringify(
        {
          schemaVersion: 1,
          manifestDigest: digest,
          platform: `${platform}-${arch}`,
          package: artifact.package,
          version: manifest.engine.version,
          executableRelPath: artifact.executable,
          programDirectoryRelPath: programDirectory,
          verifiedAt: new Date(now).toISOString(),
        },
        null,
        2,
      )}\n`,
      { mode: 0o600 },
    );
    await fs.chmod(receiptFile, 0o600);

    options.signal?.throwIfAborted?.();
    await publishEngine(engineRoot, stage, path.join(stagingRoot, "previous"), rename, log);
    return { changed: true };
  } catch (error) {
    preserveStaging = /** @type {EngineErrorLike} */ (error)?.preserveStaging === true;
    if (preserveStaging) log("office engine staging kept for recovery:", stagingRoot);
    throw error;
  } finally {
    if (!preserveStaging) await removeStaging(stagingRoot, log);
  }
}

module.exports = {
  ENGINE_DIR,
  MANIFEST,
  MIRROR_ENV,
  RECEIPT_FILE,
  ensureOfficeEngine,
  expandMirrorTemplate,
  expandMirrorValue,
  parseManifest,
  parsePrebuilds,
  resolveEngineDownloadUrls,
  supportsOfficeEngine,
  tarPath,
  validateManifest,
};
