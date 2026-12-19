// Install the pinned native CLI for the bundled Local Computer. Only the archive
// digest comes from the distribution. The receipt detects later local damage.
const { execFile } = require("node:child_process");
const { createHash } = require("node:crypto");
const fs = require("node:fs/promises");
const { createReadStream, createWriteStream, constants } = require("node:fs");
const path = require("node:path");
const { pipeline } = require("node:stream/promises");
const { setTimeout: delay } = require("node:timers/promises");
const { promisify } = require("node:util");

const VERSION = "1.4.0";
const MANIFEST = `checksums-v${VERSION}.txt`;
const RELEASE = `https://github.com/vercel-labs/agent-desktop/releases/download/v${VERSION}`;
const MAX_FILE = 64 * 1024 * 1024; // cli::verify_installation's executable limit

/** @returns {{ archive: string, files: string[] }} */
function distribution() {
  const arch = /** @type {Record<string, string>} */ ({
    x64: "x86_64",
    arm64: "aarch64",
  })[process.arch];
  const host = /** @type {Record<string, string[]>} */ ({
    win32: ["pc-windows-msvc", "agent-desktop.exe"],
    linux: ["unknown-linux-gnu", "agent-desktop", "agent-desktop-linux-clipboard-owner"],
    darwin: ["apple-darwin", "agent-desktop", "agent-desktop-macos-helper"],
  })[process.platform];
  if (!arch || !host) throw new Error("No native app control driver for this host");
  const [platform, ...files] = host;
  return { archive: `agent-desktop-v${VERSION}-${arch}-${platform}.tar.gz`, files };
}

/** @param {string} file */
async function sha256(file) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

/**
 * @param {string} directory
 * @param {string[]} files
 */
async function receipt(directory, files) {
  const lines = [];
  for (const name of files) {
    const file = path.join(directory, name);
    const stat = await fs.lstat(file);
    if (!stat.isFile() || stat.size >= MAX_FILE) throw new Error(`Invalid native file: ${name}`);
    await fs.access(file, constants.X_OK);
    lines.push(`${await sha256(file)}  ${name}`);
  }
  return lines.join("\n") + "\n";
}

/**
 * @param {string} target
 * @param {string[]} files
 */
async function verified(target, files) {
  try {
    if (!(await fs.lstat(target)).isDirectory()) return false;
    const sums = path.join(target, "SHA256SUMS");
    const stat = await fs.lstat(sums);
    if (!stat.isFile() || stat.size > 1024) return false;
    return (
      (await fs.readFile(sums, "utf8")).replaceAll("\r\n", "\n") === (await receipt(target, files))
    );
  } catch {
    return false;
  }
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

function tarPath(platform = process.platform, env = process.env) {
  if (platform !== "win32") return "/usr/bin/tar";
  const root = env?.SystemRoot?.trim() || env?.SYSTEMROOT?.trim() || "C:\\Windows";
  return path.win32.join(root, "System32", "tar.exe");
}

/**
 * Returns true only when a new installation needs a capability probe.
 *
 * @param {string} computerHome
 * @param {string} manifestPath
 * @param {{ release?: string, rename?: typeof fs.rename, signal?: AbortSignal, log?: (...args: any[]) => void }} [options]
 */
async function ensureAgentDesktop(
  computerHome,
  manifestPath,
  { release = RELEASE, rename = fs.rename, signal, log = console.warn } = {},
) {
  const { archive, files } = distribution();
  const parent = path.join(computerHome, "agent-desktop");
  const target = path.join(parent, VERSION);
  if (await verified(target, files)) return false;
  const manifest = await fs.readFile(manifestPath, "utf8");
  const entries = manifest
    .trim()
    .split(/\r?\n/)
    .map((line) => line.split(/\s+/))
    .filter(([, name]) => name === archive);
  if (entries.length !== 1 || entries[0].length !== 2 || !/^[a-f0-9]{64}$/.test(entries[0][0])) {
    throw new Error(`Invalid checksum manifest entry for ${archive}`);
  }
  await fs.mkdir(parent, { recursive: true, mode: 0o700 });
  const temp = await fs.mkdtemp(path.join(parent, ".install-"));
  const stage = path.join(temp, "stage");
  const backup = path.join(temp, "previous");
  let needsRestore = false;
  try {
    const deadline = AbortSignal.timeout(300_000);
    const downloadSignal = signal ? AbortSignal.any([signal, deadline]) : deadline;
    const response = await fetch(`${release}/${archive}`, { signal: downloadSignal });
    if (!response.ok || !response.body)
      throw new Error(`Driver download failed (HTTP ${response.status})`);
    const tarball = path.join(temp, archive);
    await pipeline(
      response.body,
      async function* (chunks) {
        let size = 0;
        for await (const chunk of chunks) {
          size += chunk.length;
          if (size > MAX_FILE * files.length) throw new Error("Driver archive is too large");
          yield chunk;
        }
      },
      createWriteStream(tarball, { flags: "wx", mode: 0o600 }),
      { signal: downloadSignal },
    );
    if ((await sha256(tarball)) !== entries[0][0])
      throw new Error(`Checksum mismatch for ${archive}`);
    const unpack = path.join(temp, "unpack");
    await fs.mkdir(unpack);
    await promisify(execFile)(tarPath(), ["-xzf", tarball, "-C", unpack], {
      windowsHide: true,
      signal,
    });
    await fs.mkdir(stage, { mode: 0o700 });
    for (const name of files) {
      const source = path.join(unpack, name);
      if (!(await fs.lstat(source)).isFile()) throw new Error(`Invalid archive member: ${name}`);
      const file = path.join(stage, name);
      await renameSoon(rename, source, file);
      await fs.chmod(file, 0o700);
    }
    await fs.writeFile(path.join(stage, "SHA256SUMS"), await receipt(stage, files), {
      mode: 0o600,
    });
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
    // Cleanup cannot change the outcome of publication. In particular, a
    // scanner holding the backup open must not suppress the daemon's refresh.
    try {
      await fs.rm(temp, { recursive: true, force: true, maxRetries: 5 });
    } catch (error) {
      log(
        `Could not clean driver staging directory ${temp}:`,
        /** @type {{ message?: string }} */ (error).message,
      );
    }
  }
}

module.exports = { ensureAgentDesktop, MANIFEST, tarPath };
