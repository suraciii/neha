// Merges single-architecture macOS electron-updater manifests (arm64 + x64)
// into one dual-architecture `latest-mac.yml`.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

/**
 * Strips matching single or double quotes around a YAML scalar.
 * @param {string} value
 */
function unquote(value) {
  const trimmed = value.trim();
  if (
    (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2) ||
    (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2)
  ) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

/**
 * Formats a YAML scalar safely (quoting values that could be misinterpreted).
 * @param {string} value
 */
function formatYamlString(value) {
  if (/[\r\n]/u.test(value)) {
    throw new Error(`manifest value must not contain newlines: ${JSON.stringify(value)}`);
  }
  if (/^[A-Za-z0-9._+/=-]+$/u.test(value)) return value;
  return `'${value.replaceAll("'", "''")}'`;
}

/**
 * Parses one electron-builder `latest-mac.yml` file.
 * @param {string} text
 * @returns {{
 *   version: string,
 *   files: Array<{ url: string, sha512: string, size: number, blockMapSize?: number }>,
 *   path: string | null,
 *   sha512: string | null,
 *   releaseDate: string | null,
 * }}
 */
export function parseMacManifest(text) {
  const lines = text.split(/\r?\n/);
  let version = null;
  let topPath = null;
  let topSha512 = null;
  let releaseDate = null;
  /** @type {Array<Record<string, string>>} */
  const rawFiles = [];
  let inFiles = false;
  /** @type {Record<string, string> | null} */
  let current = null;

  for (const rawLine of lines) {
    if (rawLine.trim() === "" || rawLine.trim().startsWith("#")) continue;
    const isTopLevel = !/^\s/u.test(rawLine);
    if (isTopLevel) {
      inFiles = false;
      current = null;
      const match = /^([A-Za-z0-9_]+):\s*(.*)$/u.exec(rawLine);
      if (!match) continue;
      const [, key, rest] = match;
      if (key === "files") {
        inFiles = true;
      } else if (key === "version") {
        version = unquote(rest);
      } else if (key === "path") {
        topPath = unquote(rest);
      } else if (key === "sha512") {
        topSha512 = unquote(rest);
      } else if (key === "releaseDate") {
        releaseDate = unquote(rest);
      }
      continue;
    }

    if (!inFiles) continue;
    const itemStart = /^\s*-\s+([A-Za-z0-9_]+):\s*(.*)$/u.exec(rawLine);
    if (itemStart) {
      current = { [itemStart[1]]: unquote(itemStart[2]) };
      rawFiles.push(current);
      continue;
    }
    const itemField = /^\s+([A-Za-z0-9_]+):\s*(.*)$/u.exec(rawLine);
    if (itemField && current) {
      current[itemField[1]] = unquote(itemField[2]);
    }
  }

  if (!version) {
    throw new Error("latest-mac.yml is missing top-level version");
  }
  const files = rawFiles.map((entry, index) => {
    const url = entry.url ?? "";
    const sha512 = entry.sha512 ?? "";
    const size = Number(entry.size);
    if (!url) throw new Error(`files[${index}] is missing url`);
    if (!sha512) throw new Error(`files[${index}] (${url}) is missing sha512`);
    if (!Number.isInteger(size) || size <= 0) {
      throw new Error(`files[${index}] (${url}) has invalid size: ${entry.size}`);
    }
    /** @type {{ url: string, sha512: string, size: number, blockMapSize?: number }} */
    const normalized = { url, sha512, size };
    if (entry.blockMapSize !== undefined) {
      const blockMapSize = Number(entry.blockMapSize);
      if (!Number.isInteger(blockMapSize) || blockMapSize <= 0) {
        throw new Error(`files[${index}] (${url}) has invalid blockMapSize: ${entry.blockMapSize}`);
      }
      normalized.blockMapSize = blockMapSize;
    }
    return normalized;
  });

  return {
    version,
    files,
    path: topPath,
    sha512: topSha512,
    releaseDate,
  };
}

/**
 * Merges arm64 and x64 `latest-mac.yml` manifests into one dual-architecture manifest.
 * @param {string} arm64Text
 * @param {string} x64Text
 * @param {{ expectedVersion?: string }} [options]
 */
export function mergeMacManifests(arm64Text, x64Text, options = {}) {
  const arm64 = parseMacManifest(arm64Text);
  const x64 = parseMacManifest(x64Text);

  if (arm64.version !== x64.version) {
    throw new Error(`manifest versions do not match: arm64=${arm64.version}, x64=${x64.version}`);
  }
  const version = arm64.version;
  if (options.expectedVersion && version !== options.expectedVersion) {
    throw new Error(
      `manifest version ${version} does not match expected ${options.expectedVersion}`,
    );
  }

  const expectedArm64Zip = `Neha-${version}-mac-arm64.zip`;
  const expectedX64Zip = `Neha-${version}-mac-x64.zip`;

  const arm64Zip = arm64.files.find((entry) => entry.url === expectedArm64Zip);
  if (!arm64Zip) {
    throw new Error(`arm64 manifest does not contain ${expectedArm64Zip}`);
  }
  const x64Zip = x64.files.find((entry) => entry.url === expectedX64Zip);
  if (!x64Zip) {
    throw new Error(`x64 manifest does not contain ${expectedX64Zip}`);
  }

  /** @type {Array<{ url: string, sha512: string, size: number, blockMapSize?: number }>} */
  const files = [];
  const seen = new Set();
  for (const entry of [...arm64.files, ...x64.files]) {
    if (seen.has(entry.url)) {
      throw new Error(`duplicate manifest file entry: ${entry.url}`);
    }
    seen.add(entry.url);
    files.push(entry);
  }

  const releaseDates = [arm64.releaseDate, x64.releaseDate].filter(
    /** @returns {value is string} */ (value) => typeof value === "string" && value.length > 0,
  );
  releaseDates.sort();
  const releaseDate = releaseDates.at(-1) ?? new Date().toISOString();

  return formatMacManifest({
    version,
    files,
    // electron-updater matches `-arm64.zip` from `files` on Apple Silicon and
    // uses top-level `path`/`sha512` as the legacy x64 default.
    path: x64Zip.url,
    sha512: x64Zip.sha512,
    releaseDate,
  });
}

/**
 * Formats a merged macOS updater manifest as YAML.
 * @param {{
 *   version: string,
 *   files: Array<{ url: string, sha512: string, size: number, blockMapSize?: number }>,
 *   path: string,
 *   sha512: string,
 *   releaseDate: string,
 * }} manifest
 */
export function formatMacManifest(manifest) {
  const lines = [`version: ${formatYamlString(manifest.version)}`, "files:"];
  for (const file of manifest.files) {
    lines.push(`  - url: ${formatYamlString(file.url)}`);
    lines.push(`    sha512: ${formatYamlString(file.sha512)}`);
    lines.push(`    size: ${file.size}`);
    if (file.blockMapSize !== undefined) {
      lines.push(`    blockMapSize: ${file.blockMapSize}`);
    }
  }
  lines.push(`path: ${formatYamlString(manifest.path)}`);
  lines.push(`sha512: ${formatYamlString(manifest.sha512)}`);
  lines.push(`releaseDate: '${manifest.releaseDate.replaceAll("'", "''")}'`);
  return `${lines.join("\n")}\n`;
}

/**
 * @param {string[]} argv
 */
export function parseArgs(argv) {
  /** @type {{ arm64?: string, x64?: string, output?: string, version?: string }} */
  const options = {};
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    if (!["--arm64", "--x64", "--output", "--version"].includes(flag)) {
      throw new Error(`unknown argument: ${flag}`);
    }
    const value = argv[i + 1];
    if (!value || value.startsWith("--")) {
      throw new Error(`${flag} requires a value`);
    }
    i += 1;
    if (flag === "--arm64") options.arm64 = value;
    else if (flag === "--x64") options.x64 = value;
    else if (flag === "--output") options.output = value;
    else if (flag === "--version") options.version = value;
  }
  if (!options.arm64 || !options.x64 || !options.output) {
    throw new Error(
      "usage: merge-mac-manifest.mjs --arm64 <path> --x64 <path> --output <path> [--version <ver>]",
    );
  }
  return {
    arm64: options.arm64,
    x64: options.x64,
    output: options.output,
    version: options.version,
  };
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  const arm64Text = fs.readFileSync(options.arm64, "utf8");
  const x64Text = fs.readFileSync(options.x64, "utf8");
  const merged = mergeMacManifests(arm64Text, x64Text, { expectedVersion: options.version });
  fs.mkdirSync(path.dirname(path.resolve(options.output)), { recursive: true });
  fs.writeFileSync(options.output, merged, "utf8");
  console.log(`Merged dual-architecture macOS manifest -> ${options.output}`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  try {
    main();
  } catch (error) {
    console.error(`error: ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  }
}
