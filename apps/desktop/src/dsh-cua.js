// Install the pinned DSH native helper for the Local Computer. The archive
// digests and extracted layout come from the distribution manifest; the
// generated SHA256SUMS receipt is shared with the Rust client that launches
// the helper and detects later local damage.
const { execFile } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs/promises");
const { createReadStream, createWriteStream } = require("node:fs");
const path = require("node:path");
const { pipeline } = require("node:stream/promises");
const { setTimeout: delay } = require("node:timers/promises");
const { promisify } = require("node:util");
const { tarPath } = require("./agent-desktop");

const VERSION = "0.4.0-alpha.1";
const MANIFEST = `manifest-v${VERSION}.json`;
const PARENT = "dsh-cua";
const MAX_ARCHIVE = 64 * 1024 * 1024;
const MAX_FILE = 64 * 1024 * 1024;
const MAX_RECEIPT = 1024 * 1024;
const HASH = /^[a-f0-9]{64}$/;
const INTEGRITY = /^sha512-[A-Za-z0-9+/]{86}==$/;
/** @typedef {{ archive: string, url: string, integrity: string, sha256: string, size: number, kind: "macos-app" | "windows-directory", source: string, entry: string, bundle?: string, target?: string, files: { source: string, target: string }[] }} DshArtifact */
/** @typedef {{ env?: NodeJS.ProcessEnv, url?: string, mirror?: string }} DownloadOptions */

/** @type {Record<string, string[]>} */
const SUPPORTED = { darwin: ["arm64", "x64"], win32: ["x64"] };

/** @param {string} [platform] @param {string} [arch] */
function supportsDshCua(platform = process.platform, arch = process.arch) {
  return Array.isArray(SUPPORTED[platform]) && SUPPORTED[platform].includes(arch);
}

/**
 * @param {string} a
 * @param {string} b
 */
function comparePaths(a, b) {
  return Buffer.compare(Buffer.from(a), Buffer.from(b));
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
function checkedPath(value, label) {
  if (!isSafeRelative(value)) throw new Error(`Invalid ${label}`);
  return value;
}

/**
 * @param {unknown} manifest
 * @param {string} platform
 * @param {string} arch
 * @returns {DshArtifact}
 */
function parseArtifact(manifest, platform, arch) {
  const parsed = /** @type {Record<string, any>} */ (manifest);
  if (
    !parsed ||
    typeof parsed !== "object" ||
    parsed.schemaVersion !== 1 ||
    parsed.version !== VERSION
  ) {
    throw new Error("Invalid DSH CUA manifest");
  }
  const artifact = parsed.artifacts?.[`${platform}-${arch}`];
  if (!artifact || typeof artifact !== "object") {
    throw new Error(`Missing DSH CUA artifact for ${platform}-${arch}`);
  }
  if (typeof artifact.archive !== "string" || !artifact.archive || artifact.archive.includes("/")) {
    throw new Error("Invalid DSH CUA manifest archive");
  }
  let url;
  try {
    url = new URL(artifact.url);
  } catch {
    throw new Error("Invalid DSH CUA manifest URL");
  }
  if (url.protocol !== "https:") throw new Error("Invalid DSH CUA manifest URL");
  if (!url.pathname.endsWith(`/${artifact.archive}`)) {
    throw new Error("DSH CUA manifest URL does not match its archive");
  }
  if (typeof artifact.integrity !== "string" || !INTEGRITY.test(artifact.integrity)) {
    throw new Error("Invalid DSH CUA manifest integrity");
  }
  if (typeof artifact.sha256 !== "string" || !HASH.test(artifact.sha256)) {
    throw new Error("Invalid DSH CUA manifest sha256");
  }
  if (!Number.isSafeInteger(artifact.size) || artifact.size <= 0 || artifact.size > MAX_ARCHIVE) {
    throw new Error("Invalid DSH CUA manifest size");
  }
  if (artifact.kind !== "macos-app" && artifact.kind !== "windows-directory") {
    throw new Error("Invalid DSH CUA manifest layout");
  }
  const source = checkedPath(artifact.source, "DSH CUA manifest source");
  if (!source.startsWith("package/")) throw new Error("Invalid DSH CUA manifest source");
  const entry = checkedPath(artifact.entry, "DSH CUA manifest entry");
  if (artifact.kind === "macos-app") {
    if (typeof artifact.bundle !== "string" || !HASH.test(artifact.bundle)) {
      throw new Error("Invalid DSH CUA manifest bundle");
    }
    if (!source.endsWith(`/${artifact.bundle}/DSH Computer Use.app`)) {
      throw new Error("Invalid DSH CUA manifest source");
    }
    if (artifact.target !== "DSH Computer Use.app")
      throw new Error("Invalid DSH CUA manifest target");
    if (!entry.startsWith(`${artifact.target}/`)) throw new Error("Invalid DSH CUA manifest entry");
  }
  if (!Array.isArray(artifact.files)) throw new Error("Invalid DSH CUA manifest files");
  const targets = new Set();
  const files = artifact.files.map((/** @type {Record<string, unknown>} */ file) => {
    if (!file || typeof file !== "object") throw new Error("Invalid DSH CUA manifest file");
    const fileSource = checkedPath(file.source, "DSH CUA manifest file source");
    if (!fileSource.startsWith("package/")) throw new Error("Invalid DSH CUA manifest file source");
    const target = checkedPath(file.target, "DSH CUA manifest file target");
    if (target === "SHA256SUMS" || targets.has(target)) {
      throw new Error("Invalid DSH CUA manifest file target");
    }
    targets.add(target);
    return { source: fileSource, target };
  });
  return /** @type {DshArtifact} */ ({ ...artifact, files });
}

/**
 * @param {DshArtifact} artifact
 */
function requiredPaths(artifact) {
  return [
    ...new Set([artifact.entry, "cua-helper.json", ...artifact.files.map((file) => file.target)]),
  ];
}

/**
 * @param {unknown} text
 */
function parseReceipt(text) {
  if (typeof text !== "string" || !text.endsWith("\n") || text.includes("\r")) return null;
  const lines = text.slice(0, -1).split("\n");
  if (lines.length === 0 || lines[0] === "") return null;
  /** @type {Array<[string, string]>} */
  const entries = [];
  /** @type {Set<string>} */
  const seen = new Set();
  /** @type {string | null} */
  let previous = null;
  for (const line of lines) {
    if (line.length < 68) return null;
    const hash = line.slice(0, 64);
    const separator = line.slice(64, 66);
    const relative = line.slice(66);
    if (!HASH.test(hash) || separator !== "  ") return null;
    if (relative === "SHA256SUMS" || !isSafeRelative(relative) || seen.has(relative)) return null;
    if (previous !== null && comparePaths(previous, relative) >= 0) return null;
    seen.add(relative);
    previous = relative;
    entries.push([hash, relative]);
  }
  return entries;
}

/**
 * @param {DshArtifact} artifact
 * @param {DownloadOptions} [options]
 */
function downloadUrl(artifact, options = {}) {
  const env = options.env ?? process.env;
  /** @type {string} */
  let candidate;
  if (options.url !== undefined) candidate = options.url;
  else if (options.mirror !== undefined) candidate = options.mirror;
  else if (env?.NEHA_DSH_CUA_MIRROR?.trim()) candidate = env.NEHA_DSH_CUA_MIRROR.trim();
  else candidate = artifact.url;
  let parsed;
  try {
    parsed = new URL(candidate);
  } catch {
    throw new Error("Invalid DSH CUA download URL");
  }
  const explicitTestUrl = options.url !== undefined && parsed.protocol === "http:";
  if (parsed.protocol !== "https:" && !explicitTestUrl) {
    throw new Error("DSH CUA downloads require an https:// URL");
  }
  return parsed.href;
}

/**
 * @param {unknown} members
 */
function validateMembers(members) {
  if (!Array.isArray(members) || members.length === 0) throw new Error("DSH CUA archive is empty");
  for (const member of members) {
    if (typeof member !== "string" || member.length === 0 || member.includes("\0")) {
      throw new Error("Unsafe DSH CUA archive member");
    }
    const name = member.endsWith("/") ? member.slice(0, -1) : member;
    if (!name || name.startsWith("/") || name.includes("\\")) {
      throw new Error(`Unsafe DSH CUA archive member: ${member}`);
    }
    if (!name.split("/").every((part) => part !== "" && part !== "." && part !== "..")) {
      throw new Error(`Unsafe DSH CUA archive member: ${member}`);
    }
  }
}

/**
 * @param {string} file
 */
async function sha256(file) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

/**
 * @param {string} file
 */
async function digests(file) {
  const hash256 = createHash("sha256");
  const hash512 = createHash("sha512");
  let size = 0;
  for await (const chunk of createReadStream(file)) {
    size += chunk.length;
    hash256.update(chunk);
    hash512.update(chunk);
  }
  return {
    size,
    sha256: hash256.digest("hex"),
    integrity: `sha512-${hash512.digest("base64")}`,
  };
}

/**
 * @param {string} root
 * @param {string} [prefix]
 */
async function listFiles(root, prefix = "") {
  /** @type {string[]} */
  const files = [];
  for (const name of await fs.readdir(root)) {
    const full = path.join(root, name);
    const stat = await fs.lstat(full);
    const relative = prefix ? `${prefix}/${name}` : name;
    if (stat.isDirectory()) files.push(...(await listFiles(full, relative)));
    else if (stat.isFile()) files.push(relative);
    else throw new Error(`Unsupported DSH CUA archive member: ${relative}`);
  }
  return files;
}

/**
 * @param {string} directory
 */
async function receipt(directory) {
  const files = (await listFiles(directory))
    .filter((relative) => relative !== "SHA256SUMS")
    .sort(comparePaths);
  /** @type {string[]} */
  const lines = [];
  for (const relative of files) {
    const full = path.join(directory, ...relative.split("/"));
    const stat = await fs.lstat(full);
    if (!stat.isFile() || stat.size >= MAX_FILE)
      throw new Error(`Invalid installed file: ${relative}`);
    lines.push(`${await sha256(full)}  ${relative}`);
  }
  return `${lines.join("\n")}\n`;
}

/**
 * @param {string} target
 * @param {DshArtifact} artifact
 */
async function verified(target, artifact) {
  try {
    if (!(await fs.lstat(target)).isDirectory()) return false;
    const sums = path.join(target, "SHA256SUMS");
    const sumsStat = await fs.lstat(sums);
    if (!sumsStat.isFile() || sumsStat.size > MAX_RECEIPT) return false;
    const entries = parseReceipt(await fs.readFile(sums, "utf8"));
    if (!entries) return false;
    const listed = new Map(entries.map(([hash, relative]) => [relative, hash]));
    for (const required of requiredPaths(artifact)) {
      if (!listed.has(required)) return false;
    }
    for (const [hash, relative] of entries) {
      const file = path.join(target, ...relative.split("/"));
      const stat = await fs.lstat(file);
      if (!stat.isFile() || stat.size >= MAX_FILE) return false;
      if ((await sha256(file)) !== hash) return false;
    }
    return true;
  } catch {
    return false;
  }
}

/**
 * @param {string} source
 * @param {string} destination
 */
async function copyTree(source, destination) {
  const stat = await fs.lstat(source);
  if (stat.isDirectory()) {
    await fs.mkdir(destination, { mode: 0o700 });
    await fs.chmod(destination, 0o700);
    for (const name of (await fs.readdir(source)).sort(comparePaths)) {
      await copyTree(path.join(source, name), path.join(destination, name));
    }
    return;
  }
  if (stat.isFile()) {
    if (stat.size >= MAX_FILE)
      throw new Error(`Invalid DSH CUA archive member: ${path.basename(source)}`);
    await fs.copyFile(source, destination);
    await fs.chmod(destination, executableMode(source, destination, stat.mode));
    return;
  }
  throw new Error(`Unsupported DSH CUA archive member: ${path.basename(source)}`);
}

// Only executables get the owner-execute bit; manifests, plists, licenses,
// receipts, and data files stay private read/write for the owner. The
// archive's Unix mode is authoritative where it carries execute bits; the
// pinned layouts also mark their bundled binaries by path so an archive that
// normalizes tar modes still installs a runnable app.
/**
 * @param {...unknown} inputs
 */
function executableMode(...inputs) {
  const [source, destination, mode] = inputs;
  const modeValue = typeof mode === "number" ? mode : 0;
  const names = [source, destination].filter((value) => typeof value === "string");
  if ((modeValue & 0o111) !== 0) return 0o700;
  if (
    names.some(
      (name) =>
        name.endsWith(".exe") ||
        name.includes(`${path.sep}Contents${path.sep}MacOS${path.sep}`) ||
        name.includes(`${path.sep}Contents${path.sep}Helpers${path.sep}`) ||
        name.includes("/Contents/MacOS/") ||
        name.includes("/Contents/Helpers/"),
    )
  ) {
    return 0o700;
  }
  return 0o600;
}

/**
 * @param {string} root
 * @param {string} relative
 */
async function archiveMember(root, relative) {
  const full = path.join(root, ...relative.split("/"));
  let stat;
  try {
    stat = await fs.lstat(full);
  } catch (error) {
    if (/** @type {{ code?: string }} */ (error).code === "ENOENT") {
      throw new Error(`Missing DSH CUA archive member: ${relative}`);
    }
    throw error;
  }
  if (!stat.isDirectory() && !stat.isFile()) {
    throw new Error(`Unsupported DSH CUA archive member: ${relative}`);
  }
  return full;
}

// Windows scanners can briefly lock a freshly written executable or directory.
/**
 * @param {(from: string, to: string) => Promise<void>} rename
 * @param {string} from
 * @param {string} to
 */
async function renameSoon(rename, from, to) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await rename(from, to);
    } catch (error) {
      const failure = /** @type {NodeJS.ErrnoException} */ (error);
      if (!["EPERM", "EBUSY"].includes(failure.code ?? "") || attempt === 5) throw error;
      await delay(40 * 2 ** attempt);
    }
  }
}

/**
 * Installs the DSH native helper for the host platform when needed.
 * Unsupported hosts (Linux and Windows arm64) return false without touching
 * the filesystem; the caller keeps using agent-desktop there.
 *
 * @param {string} computerHome
 * @param {string} manifestPath
 * @param {{ platform?: NodeJS.Platform, arch?: string, tar?: string, url?: string, mirror?: string, env?: NodeJS.ProcessEnv, rename?: typeof fs.rename, signal?: AbortSignal, log?: (...args: any[]) => void }} [options]
 */
async function ensureDshCua(computerHome, manifestPath, options = {}) {
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  if (!supportsDshCua(platform, arch)) return false;
  const { rename = fs.rename, signal, log = console.warn } = options;
  const manifest = JSON.parse(await fs.readFile(manifestPath, "utf8"));
  const artifact = parseArtifact(manifest, platform, arch);
  const parent = path.join(computerHome, PARENT);
  const target = path.join(parent, VERSION);
  if (await verified(target, artifact)) return false;
  const url = downloadUrl(artifact, options);
  const tar = options.tar ?? tarPath(platform);

  await fs.mkdir(parent, { recursive: true, mode: 0o700 });
  const temp = await fs.mkdtemp(path.join(parent, ".install-"));
  const stage = path.join(temp, "stage");
  const backup = path.join(temp, "previous");
  let needsRestore = false;
  try {
    await fs.chmod(temp, 0o700);
    const deadline = AbortSignal.timeout(300_000);
    const downloadSignal = signal ? AbortSignal.any([signal, deadline]) : deadline;
    const response = await fetch(url, { signal: downloadSignal });
    if (!response.ok || !response.body)
      throw new Error(`DSH CUA download failed (HTTP ${response.status})`);
    const tarball = path.join(temp, artifact.archive);
    let downloaded = 0;
    await pipeline(
      response.body,
      async function* (chunks) {
        for await (const chunk of chunks) {
          downloaded += chunk.length;
          if (downloaded > artifact.size) throw new Error("DSH CUA archive is too large");
          yield chunk;
        }
      },
      createWriteStream(tarball, { flags: "wx", mode: 0o600 }),
      { signal: downloadSignal },
    );
    if (downloaded !== artifact.size)
      throw new Error(`DSH CUA archive size mismatch for ${artifact.archive}`);
    const actual = await digests(tarball);
    if (actual.sha256 !== artifact.sha256)
      throw new Error(`Checksum mismatch for ${artifact.archive}`);
    if (actual.integrity !== artifact.integrity)
      throw new Error(`Integrity mismatch for ${artifact.archive}`);

    const { stdout } = await promisify(execFile)(tar, ["-tzf", tarball], {
      encoding: "utf8",
      maxBuffer: 16 * 1024 * 1024,
      windowsHide: true,
      signal,
    });
    validateMembers(stdout.split(/\r?\n/).filter((line) => line.length > 0));

    const unpack = path.join(temp, "unpack");
    await fs.mkdir(unpack, { mode: 0o700 });
    await promisify(execFile)(tar, ["-xzf", tarball, "-C", unpack], {
      windowsHide: true,
      signal,
      maxBuffer: 16 * 1024 * 1024,
    });

    await fs.mkdir(stage, { mode: 0o700 });
    await fs.chmod(stage, 0o700);
    const source = await archiveMember(unpack, artifact.source);
    if (artifact.kind === "macos-app") {
      await copyTree(source, path.join(stage, /** @type {string} */ (artifact.target)));
    } else {
      for (const name of (await fs.readdir(source)).sort(comparePaths)) {
        await copyTree(path.join(source, name), path.join(stage, name));
      }
    }
    for (const file of artifact.files) {
      const member = await archiveMember(unpack, file.source);
      if (!(await fs.lstat(member)).isFile()) {
        throw new Error(`Unsupported DSH CUA archive member: ${file.source}`);
      }
      const destination = path.join(stage, ...file.target.split("/"));
      await fs.mkdir(path.dirname(destination), { recursive: true, mode: 0o700 });
      await fs.copyFile(member, destination);
      await fs.chmod(
        destination,
        executableMode(member, destination, (await fs.lstat(member)).mode),
      );
    }
    for (const required of requiredPaths(artifact)) {
      const file = path.join(stage, ...required.split("/"));
      const stat = await fs.lstat(file).catch(() => null);
      if (!stat?.isFile()) throw new Error(`Missing DSH CUA archive member: ${required}`);
    }
    await fs.writeFile(path.join(stage, "SHA256SUMS"), await receipt(stage), { mode: 0o600 });
    await fs.chmod(path.join(stage, "SHA256SUMS"), 0o600);

    signal?.throwIfAborted();
    try {
      await renameSoon(rename, target, backup);
      needsRestore = true;
    } catch (error) {
      if (/** @type {NodeJS.ErrnoException} */ (error).code !== "ENOENT") throw error;
    }
    await renameSoon(rename, stage, target);
    needsRestore = false;
    return true;
  } finally {
    // If even rollback fails, preserve the previous installation for recovery.
    if (needsRestore) await renameSoon(rename, backup, target);
    // Cleanup cannot change the outcome of publication.
    try {
      await fs.rm(temp, { recursive: true, force: true, maxRetries: 5 });
    } catch (error) {
      log(
        `Could not clean DSH CUA staging directory ${temp}:`,
        /** @type {{ message?: string }} */ (error).message,
      );
    }
  }
}

module.exports = { ensureDshCua, supportsDshCua, VERSION, MANIFEST, tarPath };
